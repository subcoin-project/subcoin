// Additional standard headers required by includer:
// <algorithm>, <array>, <cstddef>, <cstring>, <ios>, <limits>, <ostream>, <vector>

struct CheckpointEntry {
    uint32_t vout, height, script_offset, script_len;
    uint64_t value;
    uint8_t coinbase;
};

template <size_t N>
void PutLe(uint8_t* dst, uint64_t v) noexcept {
    static_assert(N <= 8);
    for (size_t i = 0; i < N; ++i) dst[i] = static_cast<uint8_t>(v >> (i * 8));
}

void Checkpoint(ChainstateManager& chainman, const uint256& tip_hash, int height, std::ostream& out) {
    static_assert(uint256::size() == 32 && MAX_BLOCK_WEIGHT == 4'000'000 && WITNESS_SCALE_FACTOR == 4 && MAX_SCRIPT_SIZE == 10'000);
    constexpr std::string_view MAGIC{"subcoin/coins/1\0", 16};
    constexpr std::streamoff COUNT_OFFSET{80};
    constexpr size_t HEADER_BYTES{88}, MIN_TXOUT_BYTES{9};
    constexpr size_t MAX_GROUP_BYTES{MAX_BLOCK_WEIGHT / WITNESS_SCALE_FACTOR};
    constexpr size_t MAX_GROUP_ENTRIES{MAX_GROUP_BYTES / MIN_TXOUT_BYTES};

    if (height < 0) throw std::runtime_error{"negative checkpoint height"};
    if (!out || out.tellp() != std::streampos{0}) throw std::runtime_error{"checkpoint stream must start at offset 0"};
    out.seekp(0, std::ios::end);
    if (!out || out.tellp() != std::streampos{0}) throw std::runtime_error{"checkpoint stream must be empty and seekable"};
    out.seekp(0, std::ios::beg);
    if (!out || out.tellp() != std::streampos{0}) throw std::runtime_error{"checkpoint stream seek failed"};

    LOCK(cs_main);
    RequireTip(chainman, height, tip_hash);
    const uint256 genesis_hash = chainman.GetParams().GenesisBlock().GetHash();
    const CBlockIndex* genesis = chainman.ActiveChain()[0];
    if (!genesis || genesis->GetBlockHash() != genesis_hash) throw std::runtime_error{"genesis block mismatch"};
    Chainstate& cs = chainman.ActiveChainstate();
    cs.ForceFlushStateToDisk();
    auto cursor = cs.CoinsDB().Cursor();
    if (cs.CoinsTip().GetBestBlock() != tip_hash || cs.CoinsTip().GetDirtyCount() != 0 ||
        !cs.CoinsDB().GetHeadBlocks().empty() || !cursor || cursor->GetBestBlock() != tip_hash) {
        throw std::runtime_error{"coins state mismatch after flush"};
    }

    uint64_t written_bytes{0};
    auto write_bytes = [&](const uint8_t* data, size_t len) {
        if (len > static_cast<size_t>(std::numeric_limits<std::streamsize>::max()) ||
            len > std::numeric_limits<uint64_t>::max() - written_bytes) {
            throw std::runtime_error{"checkpoint stream size overflow"};
        }
        out.write(reinterpret_cast<const char*>(data), static_cast<std::streamsize>(len));
        if (!out) throw std::runtime_error{"checkpoint write failed"};
        written_bytes += static_cast<uint64_t>(len);
    };

    std::array<uint8_t, HEADER_BYTES> header{};
    std::memcpy(header.data(), MAGIC.data(), MAGIC.size());
    std::memcpy(header.data() + 16, genesis_hash.data(), 32);
    std::memcpy(header.data() + 48, tip_hash.data(), 32);
    PutLe<8>(header.data() + 80, 0);
    write_bytes(header.data(), header.size());
    if (out.tellp() != std::streampos{static_cast<std::streamoff>(HEADER_BYTES)}) throw std::runtime_error{"checkpoint header offset mismatch"};

    const uint32_t max_birth = static_cast<uint32_t>(height);
    uint64_t coin_count{0};
    bool has_group{false};
    std::array<uint8_t, 32> group_txid{};
    std::vector<CheckpointEntry> entries;
    std::vector<uint8_t> scripts;
    size_t group_bytes{0};

    auto flush_group = [&]() {
        if (entries.empty()) return;
        if (entries.size() > 1) {
            std::sort(entries.begin(), entries.end(),
                      [](const CheckpointEntry& a, const CheckpointEntry& b) { return a.vout < b.vout; });
            for (size_t i = 1; i < entries.size(); ++i) {
                if (entries[i - 1].vout >= entries[i].vout) throw std::runtime_error{"duplicate outpoint vout"};
            }
        }
        for (const CheckpointEntry& e : entries) {
            if (coin_count == std::numeric_limits<uint64_t>::max()) throw std::runtime_error{"checkpoint coin count overflow"};
            std::array<uint8_t, 53> rec{};
            std::memcpy(rec.data(), group_txid.data(), 32);
            PutLe<4>(rec.data() + 32, e.vout);
            PutLe<8>(rec.data() + 36, e.value);
            PutLe<4>(rec.data() + 44, e.height);
            rec[48] = e.coinbase;
            PutLe<4>(rec.data() + 49, e.script_len);
            write_bytes(rec.data(), rec.size());
            if (e.script_len > 0) write_bytes(scripts.data() + e.script_offset, e.script_len);
            ++coin_count;
        }
        entries.clear(); scripts.clear(); group_bytes = 0;
    };

    for (; cursor->Valid(); cursor->Next()) {
        COutPoint key; Coin coin;
        if (!cursor->GetKey(key) || !cursor->GetValue(coin) || key.hash.size() != 32 || coin.IsSpent() ||
            !MoneyRange(coin.out.nValue) || coin.nHeight == 0 || coin.nHeight > max_birth ||
            coin.out.scriptPubKey.size() > MAX_SCRIPT_SIZE || coin.out.scriptPubKey.IsUnspendable()) {
            throw std::runtime_error{"invalid coins db entry"};
        }
        std::array<uint8_t, 32> txid{};
        std::memcpy(txid.data(), key.hash.data(), 32);
        if (!has_group) {
            group_txid = txid; has_group = true;
        } else if (const int cmp = std::memcmp(group_txid.data(), txid.data(), 32); cmp > 0) {
            throw std::runtime_error{"coins cursor txid order regression"};
        } else if (cmp < 0) {
            flush_group(); group_txid = txid;
        }
        const size_t script_len = coin.out.scriptPubKey.size();
        if (key.n >= MAX_GROUP_ENTRIES || entries.size() >= MAX_GROUP_ENTRIES ||
            MIN_TXOUT_BYTES + script_len > MAX_GROUP_BYTES - group_bytes) {
            throw std::runtime_error{"coins txid group exceeds block bounds"};
        }
        const uint32_t script_offset = static_cast<uint32_t>(scripts.size());
        scripts.insert(scripts.end(), coin.out.scriptPubKey.begin(), coin.out.scriptPubKey.end());
        entries.push_back({key.n, static_cast<uint32_t>(coin.nHeight), script_offset, static_cast<uint32_t>(script_len),
                           static_cast<uint64_t>(coin.out.nValue), static_cast<uint8_t>(coin.IsCoinBase() ? 1 : 0)});
        group_bytes += MIN_TXOUT_BYTES + script_len;
    }
    flush_group();
    cursor.reset();

    if (written_bytes > static_cast<uint64_t>(std::numeric_limits<std::streamoff>::max())) throw std::runtime_error{"checkpoint stream offset overflow"};
    const std::streampos end_pos{static_cast<std::streamoff>(written_bytes)};
    if (out.tellp() != end_pos) throw std::runtime_error{"checkpoint stream end offset mismatch"};
    std::array<uint8_t, 8> count_le{};
    PutLe<8>(count_le.data(), coin_count);
    out.seekp(COUNT_OFFSET, std::ios::beg);
    if (!out || out.tellp() != std::streampos{COUNT_OFFSET}) throw std::runtime_error{"checkpoint seek to count failed"};
    out.write(reinterpret_cast<const char*>(count_le.data()), static_cast<std::streamsize>(count_le.size()));
    if (!out) throw std::runtime_error{"checkpoint backpatch write failed"};
    out.seekp(end_pos);
    if (!out || out.tellp() != end_pos || !out.flush()) throw std::runtime_error{"checkpoint finalize failed"};
}
