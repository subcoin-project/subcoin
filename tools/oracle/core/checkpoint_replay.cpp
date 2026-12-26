#include <node/blockstorage.h>
#include <kernel/bitcoinkernel.cpp>
#include <arith_uint256.h>
#include <consensus/amount.h>
#include <txdb.h>
#include <util/time.h>
#include <algorithm>
#include <array>
#include <charconv>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <ios>
#include <limits>
#include <memory>
#include <ostream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <system_error>
#include <vector>

namespace {
constexpr uint32_t MAX_RAW_BLOCK_BYTES{4'000'000};
constexpr int64_t FIXED_MOCK_TIME{1'780'000'000};
constexpr uint64_t PRUNE_TARGET_BYTES{2ULL * 1024 * 1024 * 1024};
constexpr int MAX_LAST_HEIGHT{935'000};
constexpr size_t MAX_SCHEDULE_ENTRIES{256};
constexpr size_t MAX_SCHEDULE_BYTES{MAX_SCHEDULE_ENTRIES * 8};
constexpr std::string_view FROZEN_TIP_HASH{"0000000000000000000147034958af1652b2b91bba607beacc5e72a56f0fb5ee"};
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

#include "checkpoints.cpp"

int ParseCanonicalHeight(std::string_view sv, int min_val, int max_val) {
    if (sv.empty() || (sv.size() > 1 && sv.front() == '0')) throw std::runtime_error{"non-canonical decimal height"};
    for (const char c : sv) {
        if (c < '0' || c > '9') throw std::runtime_error{"non-canonical decimal height"};
    }
    int val{0};
    const auto [ptr, ec] = std::from_chars(sv.data(), sv.data() + sv.size(), val);
    if (ec != std::errc{} || ptr != sv.data() + sv.size() || val < min_val || val > max_val)
        throw std::runtime_error{"height out of range"};
    return val;
}

std::vector<int> ReadSchedule(const char* arg, int last) {
    const fs::path path = fs::PathFromString(arg ? arg : "");
    if (path.empty()) throw std::runtime_error{"schedule path must be non-empty"};
    std::ifstream in{fs::PathToString(path), std::ios::binary};
    if (!in) throw std::runtime_error{"failed to open schedule file"};
    std::string data(MAX_SCHEDULE_BYTES + 1, '\0');
    in.read(data.data(), static_cast<std::streamsize>(data.size()));
    if (in.bad()) throw std::runtime_error{"failed reading schedule file"};
    const auto got = static_cast<size_t>(in.gcount());
    if (got == 0 || got > MAX_SCHEDULE_BYTES || !in.eof())
        throw std::runtime_error{"schedule file empty or exceeds size limit"};
    data.resize(got);
    if (data.back() != '\n') throw std::runtime_error{"schedule must be LF terminated"};
    std::vector<int> heights;
    heights.reserve(MAX_SCHEDULE_ENTRIES);
    size_t pos{0};
    while (pos < data.size()) {
        const size_t nl = data.find('\n', pos);
        if (nl == std::string::npos) throw std::runtime_error{"schedule missing LF"};
        if (heights.size() >= MAX_SCHEDULE_ENTRIES) throw std::runtime_error{"schedule exceeds max entries"};
        const int h = ParseCanonicalHeight(std::string_view{data}.substr(pos, nl - pos), 0, last);
        if (!heights.empty() && h <= heights.back()) throw std::runtime_error{"schedule heights not strictly increasing"};
        heights.push_back(h);
        pos = nl + 1;
    }
    if (heights.size() < 2 || heights.front() != 0 || heights.back() != last)
        throw std::runtime_error{"schedule must start at 0 and end at last"};
    return heights;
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

void WriteCheckpoint(ChainstateManager& chainman, const uint256& tip_hash, int height, const fs::path& out_dir) {
    // The caller owns a fresh, private directory. Publish only completed records.
    const auto path = out_dir / fs::PathFromString("coins-" + std::to_string(height) + ".bin");
    const auto pending = out_dir / "next";
    std::ofstream out{fs::PathToString(pending), std::ios::binary};
    if (!out) throw std::runtime_error{"failed to open checkpoint file"};
    Checkpoint(chainman, tip_hash, height, out);
    out.close();
    if (!out) throw std::runtime_error{"failed to close checkpoint file"};
    fs::rename(pending, path);
}

void Run(int argc, char** argv) {
    if (argc != 4) throw std::runtime_error{"usage: checkpoint_replay <fresh_output_dir> <last> <schedule_file>"};
    const int last = ParseCanonicalHeight(argv[2] ? argv[2] : "", 1, MAX_LAST_HEIGHT);
    const std::vector<int> schedule = ReadSchedule(argv[3], last);
    const fs::path out_dir = CreateNewOutputDir(argv[1]);
    SetMockTime(FIXED_MOCK_TIME);
    if (std::chrono::duration_cast<std::chrono::seconds>(NodeClock::now().time_since_epoch()).count() != FIXED_MOCK_TIME)
        throw std::runtime_error{"mock time mismatch"};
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
    {
        auto& o = btck_ChainstateManagerOptions::get(cm_opts.get());
        LOCK(o.m_mutex);
        o.m_chainman_options.assumed_valid_block = uint256{};
        o.m_blockman_options.prune_target = PRUNE_TARGET_BYTES;
        o.m_chainstate_load_options.prune = true;
    }
    auto cm = Own(btck_chainstate_manager_create(cm_opts.get()), &btck_chainstate_manager_destroy, "chainstate manager failed");
    ChainstateManager* cm_ptr = btck_ChainstateManager::get(cm.get()).m_chainman.get();
    if (!cm_ptr) throw std::runtime_error{"null internal chainstate manager"};
    if (!cm_ptr->m_blockman.IsPruneMode() || cm_ptr->m_blockman.GetPruneTarget() != PRUNE_TARGET_BYTES)
        throw std::runtime_error{"prune target mismatch"};
    const uint256 genesis_hash = cm_ptr->GetParams().GenesisBlock().GetHash();
    arith_uint256 prev_chainwork;
    {
        LOCK(cs_main);
        prev_chainwork = RequireTip(*cm_ptr, 0, genesis_hash)->nChainWork;
    }
    checked = {};
    size_t next_cut{0};
    WriteCheckpoint(*cm_ptr, genesis_hash, 0, out_dir);
    ++next_cut;

    std::vector<uint8_t> raw;
    int height{0};
    while (ReadFrame(stdin, raw)) {
        if (++height > last) throw std::runtime_error{"block stream exceeds expected height"};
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
            if ((tip->nStatus & BLOCK_FAILED_VALID) != 0 || !tip->IsValid(BLOCK_VALID_SCRIPTS) ||
                (tip->nStatus & BLOCK_VALID_MASK) != BLOCK_VALID_SCRIPTS)
                throw std::runtime_error{"active tip status not BLOCK_VALID_SCRIPTS"};
            chainwork = tip->nChainWork;
        }
        if (chainwork <= prev_chainwork) throw std::runtime_error{"chainwork did not advance"};
        prev_chainwork = chainwork;
        const std::string tip_hex = submitted_hash.ToString(), work_hex = chainwork.GetHex();
        if (tip_hex.size() != 64 || work_hex.size() != 64) throw std::runtime_error{"invalid tip hex"};
        if (last == MAX_LAST_HEIGHT && height == MAX_LAST_HEIGHT && tip_hex != FROZEN_TIP_HASH)
            throw std::runtime_error{"terminal block hash mismatch"};
        if (next_cut < schedule.size() && height == schedule[next_cut]) {
            WriteCheckpoint(*cm_ptr, submitted_hash, height, out_dir);
            ++next_cut;
        }
        if (std::fprintf(stdout, "%d,%s,%s,BLOCK_VALID_SCRIPTS\n", height, tip_hex.c_str(), work_hex.c_str()) < 0 || std::ferror(stdout))
            throw std::runtime_error{"failed writing stdout"};
    }
    if (height != last || next_cut != schedule.size() || checked.count != 0)
        throw std::runtime_error{"height, schedule, or callback mismatch at EOF"};
    if (std::fflush(stdout) != 0 || std::ferror(stdout)) throw std::runtime_error{"failed flushing stdout"};
}
} // namespace

int main(int argc, char** argv) {
    int rc{0};
    try { Run(argc, argv); } catch (const std::exception& e) { std::fprintf(stderr, "error: %s\n", e.what()); rc = 1; }
    catch (...) { std::fprintf(stderr, "error: unknown exception\n"); rc = 1; }
    SetMockTime(int64_t{0});
    return rc;
}
