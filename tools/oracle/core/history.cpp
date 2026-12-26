#include <kernel/bitcoinkernel.cpp>
#include <arith_uint256.h>
#include <consensus/amount.h>
#include <txdb.h>
#include <util/strencodings.h>
#include <util/time.h>
#include <charconv>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <fstream>
#include <locale>
#include <stdexcept>
#include <string_view>
#include <system_error>

namespace {
constexpr uint32_t MAX_RAW_BLOCK_BYTES{4'000'000};
constexpr int64_t FIXED_MOCK_TIME{1'780'000'000};
constexpr int MAX_EXPECTED_HEIGHT{91'881};
struct CheckedState { size_t count{0}; uint256 hash{}; bool valid{false}; };

template <typename T, typename Deleter>
auto Own(T* ptr, Deleter del, const char* err) {
    if (!ptr) throw std::runtime_error{err};
    return std::unique_ptr<T, Deleter>{ptr, del};
}

void OnBlockChecked(void* user_data, btck_Block* block, const btck_BlockValidationState* state) {
    std::unique_ptr<btck_Block, decltype(&btck_block_destroy)> owned{block, &btck_block_destroy};
    auto* checked = static_cast<CheckedState*>(user_data);
    if (!checked) return;
    ++checked->count;
    const auto* cblock = owned ? btck_Block::get(owned.get()).get() : nullptr;
    checked->valid = cblock && state && btck_block_validation_state_get_validation_mode(state) == btck_ValidationMode_VALID;
    if (cblock) checked->hash = cblock->GetHash();
}

const CBlockIndex* RequireTip(ChainstateManager& cm, int height, const uint256& hash) EXCLUSIVE_LOCKS_REQUIRED(cs_main) {
    const CChain& active = cm.ActiveChain();
    const CBlockIndex* tip = active.Tip();
    if (cm.ActiveChainstate().SnapshotBase() || !tip || active.Height() != height || tip->nHeight != height || tip->GetBlockHash() != hash)
        throw std::runtime_error{"active tip mismatch"};
    return tip;
}

int ParseHeight(const char* arg) {
    const std::string_view sv{arg ? arg : ""};
    int height{0};
    const auto [ptr, ec] = std::from_chars(sv.data(), sv.data() + sv.size(), height);
    if (sv.empty() || ec != std::errc{} || ptr != sv.data() + sv.size() || height < 1 || height > MAX_EXPECTED_HEIGHT)
        throw std::runtime_error{"expected height must be in 1..91881"};
    return height;
}

fs::path CreateNewOutputDir(const char* arg) {
    const fs::path raw = fs::PathFromString(arg ? arg : "");
    if (raw.empty()) throw std::runtime_error{"output directory must be non-empty"};
    fs::path dir = fs::absolute(raw).lexically_normal();
    if (dir.empty()) throw std::runtime_error{"failed to resolve output directory"};
    if (dir != dir.root_path() && !dir.has_filename()) dir = dir.parent_path();
    std::error_code ec;
    const auto st = fs::symlink_status(dir, ec);
    if ((ec && ec != std::errc::no_such_file_or_directory) || (!ec && st.type() != fs::file_type::not_found))
        throw std::runtime_error{!ec ? "output directory already exists" : "failed to inspect output directory"};
    if (ec.clear(); !fs::create_directories(dir, ec) || ec) throw std::runtime_error{"failed to create output directory"};
    return dir;
}

bool ReadFrame(std::FILE* in, std::vector<uint8_t>& raw) {
    uint8_t hdr[4]{};
    const size_t got = std::fread(hdr, 1, sizeof(hdr), in);
    if (got == 0 && !std::ferror(in)) return false;
    if (got != sizeof(hdr)) throw std::runtime_error{std::ferror(in) ? "failed reading block length" : "truncated block length"};
    const uint32_t size = (uint32_t{hdr[0]} << 24) | (uint32_t{hdr[1]} << 16) | (uint32_t{hdr[2]} << 8) | hdr[3];
    if (size == 0 || size > MAX_RAW_BLOCK_BYTES) throw std::runtime_error{"block size out of bounds"};
    raw.resize(size);
    if (std::fread(raw.data(), 1, size, in) != size) throw std::runtime_error{std::ferror(in) ? "failed reading block payload" : "truncated block payload"};
    return true;
}

void DumpCoins(ChainstateManager& chainman, const uint256& tip_hash, int height, const fs::path& path) {
    LOCK(cs_main);
    RequireTip(chainman, height, tip_hash);
    Chainstate& cs = chainman.ActiveChainstate();
    cs.ForceFlushStateToDisk();
    auto cursor = cs.CoinsDB().Cursor();
    if (cs.CoinsTip().GetBestBlock() != tip_hash || !cursor || cursor->GetBestBlock() != tip_hash)
        throw std::runtime_error{"coins state mismatch after flush"};
    std::ofstream out{fs::PathToString(path), std::ios::binary | std::ios::trunc};
    out.imbue(std::locale::classic());
    out.exceptions(std::ios::badbit | std::ios::failbit);
    for (COutPoint key; cursor->Valid(); cursor->Next()) {
        Coin coin;
        if (!cursor->GetKey(key) || !cursor->GetValue(coin) || coin.IsSpent() || !MoneyRange(coin.out.nValue))
            throw std::runtime_error{"invalid coins db entry"};
        const std::string txid = key.hash.ToString();
        if (txid.size() != 64) throw std::runtime_error{"invalid txid hex"};
        out << txid << ',' << key.n << ',' << static_cast<int64_t>(coin.out.nValue) << ',' << static_cast<uint32_t>(coin.nHeight) << ','
            << (coin.IsCoinBase() ? 1 : 0) << ',' << HexStr(std::span<const uint8_t>{coin.out.scriptPubKey.data(), coin.out.scriptPubKey.size()}) << '\n';
    }
    cursor.reset();
    out.flush(); out.close();
}

void Run(int argc, char** argv) {
    if (argc != 3) throw std::runtime_error{"usage: history <new_dir> <expected_height>"};
    const int target_height = ParseHeight(argv[2]);
    const fs::path out_dir = CreateNewOutputDir(argv[1]);
    SetMockTime(FIXED_MOCK_TIME);
    if (std::chrono::duration_cast<std::chrono::seconds>(NodeClock::now().time_since_epoch()).count() != FIXED_MOCK_TIME) throw std::runtime_error{"mock time mismatch"};
    CheckedState checked{};
    auto params = Own(btck_chain_parameters_create(btck_ChainType_MAINNET), &btck_chain_parameters_destroy, "chain params failed");
    auto ctx_opts = Own(btck_context_options_create(), &btck_context_options_destroy, "context options failed");
    btck_context_options_set_chainparams(ctx_opts.get(), params.get());
    btck_ValidationInterfaceCallbacks cbs{};
    cbs.user_data = &checked; cbs.block_checked = &OnBlockChecked;
    btck_context_options_set_validation_interface(ctx_opts.get(), cbs);
    auto ctx = Own(btck_context_create(ctx_opts.get()), &btck_context_destroy, "kernel context failed");
    const std::string data_dir = fs::PathToString(out_dir), blocks_dir = fs::PathToString(out_dir / "blocks");
    auto cm_opts = Own(btck_chainstate_manager_options_create(ctx.get(), data_dir.data(), data_dir.size(), blocks_dir.data(), blocks_dir.size()),
                       &btck_chainstate_manager_options_destroy, "chainstate options failed");
    { auto& o = btck_ChainstateManagerOptions::get(cm_opts.get()); LOCK(o.m_mutex); o.m_chainman_options.assumed_valid_block = uint256{}; }
    auto cm = Own(btck_chainstate_manager_create(cm_opts.get()), &btck_chainstate_manager_destroy, "chainstate manager failed");
    ChainstateManager* cm_ptr = btck_ChainstateManager::get(cm.get()).m_chainman.get();
    if (!cm_ptr) throw std::runtime_error{"null internal chainstate manager"};
    uint256 last_tip_hash = cm_ptr->GetParams().GenesisBlock().GetHash();
    { LOCK(cs_main); RequireTip(*cm_ptr, 0, last_tip_hash); }
    checked = {};
    std::vector<uint8_t> raw;
    int height{0};
    while (ReadFrame(stdin, raw)) {
        if (++height > target_height) throw std::runtime_error{"block stream exceeds expected height"};
        auto block = Own(btck_block_create(raw.data(), raw.size()), &btck_block_destroy, "block deserialize failed");
        const auto& cblock = btck_Block::get(block.get());
        if (!cblock) throw std::runtime_error{"null deserialized block"};
        DataStream rt{};
        rt << TX_WITH_WITNESS(*cblock);
        if (rt.size() != raw.size() || std::memcmp(rt.data(), raw.data(), raw.size()) != 0)
            throw std::runtime_error{"non-canonical block or trailing bytes"};
        const uint256 submitted_hash = cblock->GetHash();
        if (checked.count != 0) throw std::runtime_error{"unexpected block_checked before process_block"};
        int new_block{0};
        if (btck_chainstate_manager_process_block(cm.get(), block.get(), &new_block) != 0 || new_block != 1 ||
            checked.count != 1 || !checked.valid || checked.hash != submitted_hash)
            throw std::runtime_error{"block processing or validation failed"};
        checked = {};
        arith_uint256 chainwork;
        {
            LOCK(cs_main);
            const CBlockIndex* tip = RequireTip(*cm_ptr, height, submitted_hash);
            if ((tip->nStatus & BLOCK_FAILED_VALID) != 0 || !tip->IsValid(BLOCK_VALID_SCRIPTS) || (tip->nStatus & BLOCK_VALID_MASK) != BLOCK_VALID_SCRIPTS)
                throw std::runtime_error{"active tip status not BLOCK_VALID_SCRIPTS"};
            chainwork = tip->nChainWork;
        }
        last_tip_hash = submitted_hash;
        const std::string tip_hex = last_tip_hash.ToString(), work_hex = chainwork.GetHex();
        if (tip_hex.size() != 64 || work_hex.size() != 64) throw std::runtime_error{"invalid tip hex"};
        if (std::fprintf(stdout, "%d,%s,%s,BLOCK_VALID_SCRIPTS\n", height, tip_hex.c_str(), work_hex.c_str()) < 0 || std::ferror(stdout))
            throw std::runtime_error{"failed writing stdout"};
    }
    if (height != target_height || checked.count != 0) throw std::runtime_error{"height or callback mismatch at EOF"};
    if (std::fflush(stdout) != 0 || std::ferror(stdout)) throw std::runtime_error{"failed flushing stdout"};
    DumpCoins(*cm_ptr, last_tip_hash, height, out_dir / "coins.csv");
}
} // namespace

int main(int argc, char** argv) {
    int rc{0};
    try { Run(argc, argv); } catch (const std::exception& e) { std::fprintf(stderr, "error: %s\n", e.what()); rc = 1; }
    catch (...) { std::fprintf(stderr, "error: unknown exception\n"); rc = 1; }
    SetMockTime(int64_t{0});
    return rc;
}
