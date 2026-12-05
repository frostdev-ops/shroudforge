// SPDX-License-Identifier: MIT
// Kiln layer: host test of the host's own code changes (code-inventory/kiln_host_code.h; abi/runtime_host.h
// code_changes, Kiln 0.2.0-dev.32.19) and of upstream's executable-file check (code-inventory/original_file_policy.h:
// compare_image, admit) reading through them, on a made-up image with the real instruction decoder (Zydis). Portable, no
// Windows calls: kiln/native/tests/test-host-code.sh. The same reader inside the real resolver, against a real exe and
// its file: host_code_graph_test.cpp (Windows).
#include "code-inventory/kiln_host_code.h"
#include "code-inventory/original_file_policy.h"

#include <Zydis/Zydis.h>

#include <cstdio>
#include <functional>
#include <map>
#include <string>
#include <vector>

using namespace OriginalFile;

namespace {
int checks{}, failures{};
void check(bool ok, const char* what) {
    ++checks;
    if (!ok) {
        ++failures;
        std::printf("FAIL %s\n", what);
    }
}

InstructionStep decode(const std::uint8_t* p, std::size_t n) {
    ZydisDecoder decoder;
    ZydisDecoderInit(&decoder, ZYDIS_MACHINE_MODE_LONG_64, ZYDIS_STACK_WIDTH_64);
    ZydisDecodedInstruction instruction{};
    std::array<ZydisDecodedOperand, ZYDIS_MAX_OPERAND_COUNT> operands{};
    if (!ZYAN_SUCCESS(ZydisDecoderDecodeFull(&decoder, p, n, &instruction, operands.data()))) return {0};
    InstructionStep step{instruction.length};
    const auto category = instruction.meta.category;
    step.fallthrough = category != ZYDIS_CATEGORY_UNCOND_BR && category != ZYDIS_CATEGORY_RET &&
        category != ZYDIS_CATEGORY_INTERRUPT && instruction.mnemonic != ZYDIS_MNEMONIC_UD2;
    if ((category == ZYDIS_CATEGORY_UNCOND_BR || category == ZYDIS_CATEGORY_COND_BR) &&
        operands[0].type == ZYDIS_OPERAND_TYPE_IMMEDIATE && operands[0].imm.is_relative) {
        step.branch = true;
        step.relative = operands[0].imm.value.s;
    }
    return step;
}

// ---- the image: one code section [0x1000, 0x1400) of three functions, the rest of the image unread ----
constexpr std::uint64_t kBase = 0x140000000ull;
constexpr std::uint32_t kImage = 0x4000, kText = 0x1000, kTextSize = 0x400;
constexpr std::uint64_t kStub = kBase + kImage + 0x10000;  // a hook's code: outside the image, executable
constexpr std::uint32_t kPlace = 0x1000, kApply = 0x1100, kClamp = 0x1200;  // the functions (each 0x40 bytes)
std::vector<std::uint8_t> file_bytes(kImage), memory(kImage);

// push rbx; 8 x mov eax, imm32; pop rbx; ret; int3 padding to 0x40
void function_at(std::uint32_t rva, std::uint8_t seed) {
    auto* p = file_bytes.data() + rva;
    std::size_t at{};
    p[at++] = 0x53;
    for (int i = 0; i < 8; ++i) {
        p[at++] = 0xb8;
        for (int b = 0; b < 4; ++b) p[at++] = static_cast<std::uint8_t>(seed + i * 4 + b);
    }
    p[at++] = 0x5b;
    p[at++] = 0xc3;
    while (at < 0x40) p[at++] = 0xcc;
}
std::map<std::uint32_t, std::uint32_t> owners;
std::map<std::uint32_t, std::vector<Range>> procedures;
void build_image() {
    function_at(kPlace, 0x10);
    function_at(kApply, 0x50);
    function_at(kClamp, 0x90);
    for (auto rva = kText; rva < kText + kTextSize; ++rva)
        if (rva >= kClamp + 0x40) file_bytes[rva] = 0xcc;
    for (auto f : {kPlace, kApply, kClamp}) {
        owners[f] = f;
        procedures[f] = {{f, f + 0x40}};
    }
    owners[kClamp + 0x40] = kClamp + 0x40;  // the padding after the last function: its own "function"
    procedures[kClamp + 0x40] = {{kClamp + 0x40, kText + kTextSize}};
    memory = file_bytes;
}
std::vector<std::uint8_t> jump_to(std::uint64_t from, std::uint64_t to, std::size_t span) {
    std::vector<std::uint8_t> b(span, 0x90);
    b[0] = 0xe9;
    const auto rel = static_cast<std::int32_t>(static_cast<std::int64_t>(to) - static_cast<std::int64_t>(from + 5));
    std::memcpy(b.data() + 1, &rel, 4);
    return b;
}

// ---- the host: records (rva, original, installed) and a generation, as Kiln keeps them ----
struct Record { std::uint32_t rva; std::vector<std::uint8_t> original, installed; };
std::vector<Record> records;
std::uint64_t generation = 1;
unsigned list_calls{};
std::function<void()> on_list;  // runs inside the next list call, after it has its answer
std::vector<std::uint8_t> serialize(const std::vector<Record>& list) {
    std::vector<const Record*> sorted;
    for (const auto& r : list) sorted.push_back(&r);
    std::sort(sorted.begin(), sorted.end(), [](auto* a, auto* b) { return a->rva < b->rva; });
    std::vector<std::uint8_t> out;
    for (const auto* r : sorted) {
        const auto size = static_cast<std::uint32_t>(r->installed.size());
        for (int i = 0; i < 4; ++i) out.push_back(static_cast<std::uint8_t>(r->rva >> (8 * i)));
        for (int i = 0; i < 4; ++i) out.push_back(static_cast<std::uint8_t>(size >> (8 * i)));
        out.insert(out.end(), r->original.begin(), r->original.end());
        out.insert(out.end(), r->installed.begin(), r->installed.end());
    }
    return out;
}
std::uint64_t host_generation() { return generation; }
std::size_t host_list(std::uint8_t* out, std::size_t capacity, std::uint64_t* g) {
    ++list_calls;
    const auto bytes = serialize(records);
    *g = generation;
    if (out && bytes.size() <= capacity) std::memcpy(out, bytes.data(), bytes.size());
    if (on_list) {  // after this answer, before the next call
        auto run = std::move(on_list);
        on_list = nullptr;
        run();
    }
    return bytes.size();
}
// Kiln's order: record (generation moves), then write.
void kiln_change(std::uint32_t rva, const std::vector<std::uint8_t>& bytes, const std::vector<std::uint8_t>* original = nullptr) {
    records.push_back({rva, original ? *original : std::vector<std::uint8_t>(memory.begin() + rva, memory.begin() + rva + bytes.size()), bytes});
    ++generation;
    std::copy(bytes.begin(), bytes.end(), memory.begin() + rva);
}
void reset() {
    memory = file_bytes;
    records.clear();
    ++generation;
}

// ---- readers ----
bool live_rva(std::uint32_t rva, std::uint8_t* out, std::size_t n) {
    if (rva > kImage || n > kImage - rva) return false;
    std::memcpy(out, memory.data() + rva, n);
    return true;
}
// The file's executable section only (as FileImage::Read: false for any byte outside it).
bool file_rva(std::uint32_t rva, std::uint8_t* out, std::size_t n) {
    if (rva < kText || rva - kText > kTextSize || n > kTextSize - (rva - kText)) return false;
    std::memcpy(out, file_bytes.data() + rva, n);
    return true;
}
bool host_read(std::uint32_t rva, std::uint8_t* out, std::size_t n) {
    return KilnHostCode::source().Read(kImage, rva, out, n, live_rva, file_rva);
}
using Reader = std::function<bool(std::uint64_t, void*, std::size_t)>;
Reader by_address(bool through_host) {
    return [through_host](std::uint64_t at, void* out, std::size_t n) {
        if (at < kBase || at - kBase > kImage) return false;
        const auto rva = static_cast<std::uint32_t>(at - kBase);
        auto* o = static_cast<std::uint8_t*>(out);
        return through_host ? host_read(rva, o, n) : live_rva(rva, o, n);
    };
}
bool executable(std::uint64_t at) { return at >= kStub && at < kStub + 0x1000; }
const Reader file_by_address = [](std::uint64_t at, void* out, std::size_t n) {
    return at >= kBase && at - kBase <= kImage && file_rva(static_cast<std::uint32_t>(at - kBase), static_cast<std::uint8_t*>(out), n);
};

ImageCheck compare(bool through_host) {
    const Reader& file = file_by_address;
    const Reader live = by_address(through_host);
    const std::vector<CodeSection> sections{{kText, std::span<const std::uint8_t>(file_bytes.data() + kText, kTextSize)}};
    return compare_image(kBase, kImage, sections, owners, procedures,
        [&](std::uint32_t rva, void* out, std::size_t n) { return live(kBase + rva, out, n); },
        [&](std::uint32_t entry, Detour& record) {
            return admit(kBase, entry, procedures.at(entry), file, live, decode, executable, record);
        },
        file, live, decode, executable);
}

// ---- the parts ----
void test_parse() {
    using KilnHostCode::parse;
    KilnHostCode::Changes out;
    const std::vector<Record> two{{0x1001, {1, 2, 3, 4, 5}, {0xe9, 0, 0, 0, 0}}, {0x1200, {0x76}, {0xeb}}};
    auto bytes = serialize(two);
    check(parse(bytes, kImage, out) && out.size() == 2 && out[0].rva == 0x1001 && out[0].size == 5 &&
              out[0].original == std::vector<std::uint8_t>{1, 2, 3, 4, 5} && out[1].installed == std::vector<std::uint8_t>{0xeb},
          "parse: two records");
    check(parse({}, kImage, out) && out.empty(), "parse: an empty list");
    auto cut = bytes;
    cut.pop_back();
    check(!parse(cut, kImage, out) && out.empty(), "parse: a truncated record refuses the whole list");
    auto header = bytes;
    header.resize(bytes.size() + 3);
    check(!parse(header, kImage, out) && out.empty(), "parse: a truncated header");
    check(!parse(serialize({{0x1000, {}, {}}}), kImage, out), "parse: size 0");
    check(!parse(serialize({{0x1000, {1, 2}, {3, 4}}, {0x1001, {5}, {6}}}), kImage, out), "parse: overlapping records");
    std::vector<std::uint8_t> unsorted = serialize({{0x1200, {1}, {2}}});
    const auto second = serialize({{0x1100, {3}, {4}}});
    unsorted.insert(unsorted.end(), second.begin(), second.end());
    check(!parse(unsorted, kImage, out) && out.empty(), "parse: unsorted records");
    check(!parse(serialize({{kImage - 1, {1, 2}, {3, 4}}}), kImage, out), "parse: a record past the image");
    check(parse(serialize({{kImage - 2, {1, 2}, {3, 4}}}), kImage, out) && out.size() == 1, "parse: a record ending at the image's end");
    std::vector<std::uint8_t> huge(8, 0);
    huge[4] = 0xff, huge[5] = 0xff, huge[6] = 0xff, huge[7] = 0x7f;
    check(!parse(huge, kImage, out), "parse: a size larger than the list");
}

void test_restore() {
    reset();
    KilnHostCode::Changes changes;
    const auto site = kPlace + 6;  // the second mov
    const auto hook = jump_to(kBase + site, kStub, 5);
    kiln_change(site, hook);
    KilnHostCode::parse(serialize(records), kImage, changes);
    std::uint8_t window[0x40];
    live_rva(kPlace, window, sizeof window);
    check(KilnHostCode::restore(changes, kPlace, window, sizeof window, live_rva, file_rva) == 1 &&
              !std::memcmp(window, file_bytes.data() + kPlace, sizeof window),
          "restore: the change reads as the file's bytes");
    std::uint8_t part[3];
    live_rva(site + 2, part, sizeof part);
    check(KilnHostCode::restore(changes, site + 2, part, sizeof part, live_rva, file_rva) == 1 &&
              !std::memcmp(part, file_bytes.data() + site + 2, sizeof part),
          "restore: a window over part of a change (the rest checked live)");
    memory[site + 4] ^= 0x40;  // another module's byte over the part outside the window
    live_rva(site + 1, part, 2);
    check(KilnHostCode::restore(changes, site + 1, part, 2, live_rva, file_rva) == 0, "restore: the rest of the change is not Kiln's: none");
    memory[site + 4] ^= 0x40;
    std::uint8_t one = 0;
    live_rva(site, &one, 1);
    check(KilnHostCode::restore(changes, site, &one, 1, live_rva, file_rva) == 1 && one == file_bytes[site],
          "restore: one byte of a change");
    auto other = hook;
    other[1] ^= 0x10;
    std::copy(other.begin(), other.end(), memory.begin() + site);  // another module's jump over Kiln's
    live_rva(kPlace, window, sizeof window);
    check(KilnHostCode::restore(changes, kPlace, window, sizeof window, live_rva, file_rva) == 0 &&
              !std::memcmp(window + 6, other.data(), 5),
          "restore: bytes that are not the installed ones read as they are");
    std::copy(file_bytes.begin() + site, file_bytes.begin() + site + 5, memory.begin() + site);
    live_rva(kPlace, window, sizeof window);
    check(KilnHostCode::restore(changes, kPlace, window, sizeof window, live_rva, file_rva) == 0 &&
              !std::memcmp(window, file_bytes.data() + kPlace, sizeof window),
          "restore: the file's bytes back (Kiln took its change away): nothing to do");
    // Kiln's original is not the file's: none
    KilnHostCode::Changes wrong;
    auto bad = records;
    bad[0].original[0] ^= 1;
    KilnHostCode::parse(serialize(bad), kImage, wrong);
    std::copy(hook.begin(), hook.end(), memory.begin() + site);
    live_rva(kPlace, window, sizeof window);
    check(KilnHostCode::restore(wrong, kPlace, window, sizeof window, live_rva, file_rva) == 0, "restore: an original that is not the file's: none");
    // outside the file's executable section: none (the file reader refuses it)
    KilnHostCode::Changes outside;
    KilnHostCode::parse(serialize({{0x2000, {memory[0x2000]}, {0x99}}}), kImage, outside);
    memory[0x2000] = 0x99;
    check(KilnHostCode::restore(outside, 0x2000, &memory[0x2000], 1, live_rva, file_rva) == 0 && memory[0x2000] == 0x99,
          "restore: a change outside the image's code: none");
    reset();
}

void test_source() {
    auto& source = KilnHostCode::source();
    reset();
    std::uint8_t b[0x40];
    check(!source.Offered(), "no host: no list");
    memory[kPlace + 7] ^= 0xff;
    check(host_read(kPlace, b, sizeof b) && b[7] == memory[kPlace + 7], "no host: the live bytes");
    memory[kPlace + 7] ^= 0xff;
    source.Offer(&host_generation, nullptr);
    check(!source.Offered(), "one function alone is no host");
    source.Offer(&host_generation, &host_list);
    check(source.Offered(), "a host with both functions");
    list_calls = 0;
    check(host_read(kPlace, b, sizeof b) && list_calls == 1, "the first read fetches the (empty) list");
    list_calls = 0;
    check(host_read(kPlace, b, sizeof b) && list_calls == 0, "an unchanged generation: no fetch");
    const auto site = kPlace + 11;
    kiln_change(site, jump_to(kBase + site, kStub, 5));
    list_calls = 0;
    check(host_read(kPlace, b, sizeof b) && !std::memcmp(b, file_bytes.data() + kPlace, sizeof b) && list_calls == 2,
          "a change made after the list was fetched: fetched again, read as the file's");
    // A write the cached list does not have yet (Kiln records, then writes): bytes written while the reader copies.
    const auto later = kApply + 1;
    const auto later_hook = jump_to(kBase + later, kStub + 16, 5);
    bool written = false;
    const auto racing = [&](std::uint32_t rva, std::uint8_t* out, std::size_t n) {
        if (!written && rva == kApply) {  // the writer gets in between the reader's list and its copy
            written = true;
            kiln_change(later, later_hook);
            memory[later + 3] ^= 0x5a;  // ...and is half done when the copy is made
            const bool ok = live_rva(rva, out, n);
            memory[later + 3] ^= 0x5a;
            return ok;
        }
        return live_rva(rva, out, n);
    };
    check(source.Read(kImage, kApply, b, sizeof b, racing, file_rva) && written &&
              !std::memcmp(b, file_bytes.data() + kApply, sizeof b),
          "a write between the list and the copy, half done during it: copied again, read as the file's");
    // a host whose generation never settles: the reader still answers, after 16 rounds with the plain live bytes (judged
    // exactly as without a host, Kiln's change at kApply + 1 included)
    const auto restless = +[]() -> std::uint64_t { return ++generation; };
    source.Offer(restless, &host_list);
    list_calls = 0;
    check(host_read(kApply, b, sizeof b) && !std::memcmp(b, memory.data() + kApply, sizeof b) &&
              std::memcmp(b, file_bytes.data() + kApply, sizeof b) && list_calls > 2 && list_calls <= 32,
          "a generation that never settles: after 16 rounds, the plain live bytes");
    source.Offer(&host_generation, &host_list);
    // the list grows between its size and its fetch
    on_list = [&] { kiln_change(kClamp + 6, {0x99}); };
    check(host_read(kClamp, b, sizeof b) && !std::memcmp(b, file_bytes.data() + kClamp, sizeof b),
          "a list that grew while it was fetched");
    // a malformed list: none of it
    source.Offer(&host_generation, +[](std::uint8_t* out, std::size_t capacity, std::uint64_t* g) -> std::size_t {
        *g = generation;
        static const std::uint8_t bad[9] = {0, 0x10, 0, 0, 1, 0, 0, 0, 0x53};  // one record, its installed byte missing
        if (out && capacity >= sizeof bad) std::memcpy(out, bad, sizeof bad);
        return sizeof bad;
    });
    check(host_read(kPlace, b, sizeof b) && !std::memcmp(b + 11, memory.data() + site, 5), "a malformed list: nothing read as the file's");
    std::size_t listed{}, restored{};
    source.Offer(&host_generation, &host_list);
    source.Count(kImage, listed, restored, live_rva, file_rva);
    check(listed == 3 && restored == 3, "Count: three listed, three read as the file's");
    source.Offer(nullptr, nullptr);
    check(!source.Offered() && host_read(kPlace, b, sizeof b) && !std::memcmp(b + 11, memory.data() + site, 5),
          "the host taken away: the live bytes");
    reset();
}

// Upstream's whole-image check through the host's list (resolve_original_call_graph.cpp reads it this way).
void test_compare_image() {
    auto& source = KilnHostCode::source();
    const auto mid = kPlace + 11;
    const auto mid_hook = jump_to(kBase + mid, kStub, 5);
    const auto entry_hook = jump_to(kBase + kApply, kStub + 32, 6);  // push rbx + the first mov's... (whole instructions)
    const std::vector<std::uint8_t> guard{static_cast<std::uint8_t>(file_bytes[kClamp + 8] ^ 0x01)};

    // undeclared: judged as before
    reset();
    source.Offer(&host_generation, &host_list);
    std::copy(mid_hook.begin(), mid_hook.end(), memory.begin() + mid);
    auto r = compare(true);
    check(!r.reason && r.interiors == 1 && r.held == std::vector<std::uint32_t>{kPlace},
          "undeclared mid hook: the file accepted beside an interior jump, its function held (as before)");
    memory[kClamp + 8] = guard[0];
    r = compare(true);
    check(r.reason && r.rva == kClamp, "undeclared in-place byte: the file refused at its function (as before)");
    reset();
    std::copy(entry_hook.begin(), entry_hook.end(), memory.begin() + kApply);
    Detour d;
    check(admit(kBase, kApply, procedures.at(kApply), file_by_address, by_address(true), decode, executable, d) == Admission::detour &&
              d.target == kStub + 32,
          "undeclared entry jump: an entry detour (as before)");

    // declared: the file's bytes
    reset();
    kiln_change(mid, mid_hook);
    kiln_change(kApply, entry_hook);
    kiln_change(kClamp + 8, guard);
    r = compare(false);
    check(r.reason != nullptr, "without the host's list the same image is refused");
    r = compare(true);
    check(!r.reason && r.entries == 0 && r.interiors == 0 && r.held.empty(),
          "declared mid hook, entry jump and in-place byte: the file accepted, nothing held");
    check(admit(kBase, kApply, procedures.at(kApply), file_by_address, by_address(true), decode, executable, d) == Admission::live,
          "a declared entry jump: the function reads live as the file has it");
    check(admit(kBase, kPlace, procedures.at(kPlace), file_by_address, by_address(true), decode, executable, d) == Admission::live,
          "a declared mid hook: its function reads live as the file has it");

    // a foreign change on top of a declared one, and a declared one whose original is not the file's: as before
    const auto other = jump_to(kBase + mid, kStub + 0x100, 5);  // its own target
    std::copy(other.begin(), other.end(), memory.begin() + mid);
    r = compare(true);
    check(!r.reason && r.interiors == 1 && r.held == std::vector<std::uint32_t>{kPlace},
          "another module's jump over Kiln's mid hook: an interior jump, held (as before)");
    std::copy(mid_hook.begin(), mid_hook.end(), memory.begin() + mid);
    reset();
    auto wrong = std::vector<std::uint8_t>{static_cast<std::uint8_t>(file_bytes[kClamp + 8] ^ 0x80)};
    kiln_change(kClamp + 8, guard, &wrong);
    r = compare(true);
    check(r.reason && r.rva == kClamp, "a declared byte whose original is not the file's: refused (as before)");

    // a change made after the check (a setting switched on later): reads as the file's at once
    reset();
    r = compare(true);
    check(!r.reason, "nothing changed: accepted");
    std::uint8_t evidence[0x40];
    std::memcpy(evidence, file_bytes.data() + kPlace, sizeof evidence);
    kiln_change(mid, mid_hook);
    std::uint8_t now[0x40];
    check(live_rva(kPlace, now, sizeof now) && std::memcmp(now, evidence, sizeof now), "the live bytes differ from the evidence");
    check(host_read(kPlace, now, sizeof now) && !std::memcmp(now, evidence, sizeof now),
          "the evidence still matches through the host's list (EvidenceUnchanged's second read)");
    memory[kPlace + 30] ^= 0x01;
    check(host_read(kPlace, now, sizeof now) && std::memcmp(now, evidence, sizeof now), "...but not with another module's byte in it");
    source.Offer(nullptr, nullptr);
    reset();
}
}  // namespace

int main() {
    build_image();
    test_parse();
    test_restore();
    test_source();
    test_compare_image();
    std::printf("host code checks: %d, failed: %d\n", checks, failures);
    return failures ? 1 : 0;
}
