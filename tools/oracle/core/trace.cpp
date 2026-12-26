#include <coins.h>
#include <consensus/amount.h>
#include <consensus/tx_check.h>
#include <consensus/tx_verify.h>
#include <consensus/validation.h>
#include <algorithm>
#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <string>
#include <string_view>
#include <unistd.h>

namespace {
constexpr size_t kFrameLen = 44, kReadCap = 45;
constexpr uint64_t kMaxMoney = 2100000000000000ULL, kMaxCoreAmount = 9223372036854775807ULL;
constexpr uint32_t kMaxCoreHeight = 2147483647U;
static_assert(MAX_MONEY == 2100000000000000LL && kMaxMoney <= kMaxCoreAmount);
static_assert(std::numeric_limits<int>::max() >= 2147483647 && std::numeric_limits<CAmount>::max() == 9223372036854775807LL);

struct Slot { bool present; uint64_t amount; uint32_t height; bool coinbase; };
struct Frame { uint32_t spend_height; Slot slots[2]; uint8_t count; uint8_t keys[2]; uint64_t output; };
uint32_t u32le(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}
uint64_t u64le(const uint8_t* p) {
    return static_cast<uint64_t>(u32le(p)) | (static_cast<uint64_t>(u32le(p + 4)) << 32);
}
bool read_prefix(uint8_t* buf, size_t cap, size_t& len) {
    for (len = 0; len < cap;) {
        const ssize_t n = ::read(STDIN_FILENO, buf + len, cap - len);
        if (n == 0) return true;
        if (n < 0) { if (errno == EINTR) continue; return false; }
        len += static_cast<size_t>(n);
    }
    return true;
}

int write_line(std::string_view line) {
    std::string out(line);
    out.push_back('\n');
    for (size_t sent = 0; sent < out.size();) {
        const ssize_t n = ::write(STDOUT_FILENO, out.data() + sent, out.size() - sent);
        if (n <= 0) { if (n < 0 && errno == EINTR) continue; return 1; }
        sent += static_cast<size_t>(n);
    }
    return 0;
}

bool parse_slot(const uint8_t* p, uint32_t spend_height, Slot& slot) {
    const uint8_t presence = p[0], coinbase = p[13];
    const uint64_t amount = u64le(p + 1);
    const uint32_t height = u32le(p + 9);
    if (presence == 0) { slot = {}; return amount == 0 && height == 0 && coinbase == 0; }
    if (presence != 1 || coinbase > 1 || amount > kMaxMoney || height > spend_height) return false;
    slot = {true, amount, height, coinbase == 1};
    return true;
}

bool parse_frame(const uint8_t* buf, size_t len, Frame& f) {
    if (len != kFrameLen || buf[0] != 1) return false;
    f.spend_height = u32le(buf + 1);
    if (!parse_slot(buf + 5, f.spend_height, f.slots[0]) || !parse_slot(buf + 19, f.spend_height, f.slots[1])) return false;
    f.count = buf[33];
    f.keys[0] = buf[34]; f.keys[1] = buf[35];
    if ((f.count != 1 && f.count != 2) || f.keys[0] > 1) return false;
    if (f.count == 1 ? f.keys[1] != 0xff : f.keys[1] > 1) return false;
    f.output = u64le(buf + 36);
    return true;
}

COutPoint make_outpoint(uint8_t key) {
    uint256 h;
    std::fill(h.begin(), h.end(), static_cast<unsigned char>(key == 0 ? 0x11 : 0x22));
    return COutPoint(Txid::FromUint256(h), 0);
}

int write_reject(std::string_view stage, const TxValidationState& state) {
    const std::string reason = state.GetRejectReason();
    if (!state.IsInvalid() || reason.empty() || reason.find_first_of("\r\n") != std::string::npos) return 1;
    return write_line("reject " + std::string(stage) + " " + reason);
}
} // namespace
int main() {
    uint8_t buf[kReadCap]{};
    size_t len = 0;
    if (!read_prefix(buf, kReadCap, len)) return 1;
    Frame f{};
    if (!parse_frame(buf, len, f)) return write_line("local-only malformed");
    const bool ok = f.spend_height <= kMaxCoreHeight && f.output <= kMaxCoreAmount &&
                    (!f.slots[0].present || f.slots[0].height <= kMaxCoreHeight) &&
                    (!f.slots[1].present || f.slots[1].height <= kMaxCoreHeight);
    if (!ok) return write_line("local-only unrepresentable");
    CScript op_true; op_true << OP_TRUE;
    CCoinsView base{}; CCoinsViewCache view(&base, true);
    for (uint8_t i = 0; i < 2; ++i) if (f.slots[i].present) {
        view.AddCoin(make_outpoint(i), Coin(CTxOut(static_cast<CAmount>(f.slots[i].amount), op_true),
                     static_cast<int>(f.slots[i].height), f.slots[i].coinbase), false);
    }
    CMutableTransaction mtx;
    mtx.version = 1; mtx.nLockTime = 0;
    for (uint8_t i = 0; i < f.count; ++i) mtx.vin.emplace_back(make_outpoint(f.keys[i]));
    mtx.vout.emplace_back(static_cast<CAmount>(f.output), op_true);
    const CTransaction tx{mtx};
    TxValidationState tx_state, in_state;
    if (!CheckTransaction(tx, tx_state)) return write_reject("CheckTransaction", tx_state);
    CAmount fee{0};
    if (!Consensus::CheckTxInputs(tx, in_state, view, static_cast<int>(f.spend_height), fee)) return write_reject("CheckTxInputs", in_state);
    return write_line("accept " + std::to_string(fee));
}
