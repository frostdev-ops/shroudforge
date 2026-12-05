// SPDX-License-Identifier: MIT
// Kiln layer: the host's own code changes (abi/runtime_host.h code_changes; code-inventory/kiln_host_code.h) through
// the real original-code reader (code-inventory/resolve_original_call_graph.cpp), against this exe's own code and its
// file on disk. The "game" is a handful of functions below, changed in memory the way Kiln changes the game:
//   place_prop_fixture   two mid hooks (E9 to a stub outside the image, then 0x90), as kiln-gameplay's on PlaceProp
//   apply_fixture        an entry detour (E9 to the stub), as Kiln's links on ApplyMaterials and the inventory calls
//   clamp_fixture        one byte changed in place, as kiln-content's stack guard (StackClamp 0x76 -> 0xEB)
// and a contract is resolved the way submit_building_prop_spawn.cpp's resolve_contract does it: FindUniqueReachable
// from the root to the helper, the helper and the root captured as evidence, the caller between them read with
// ReadOriginalProcedure, then validate_code (EvidenceUnchanged && DetoursUnchanged).
// The executable file is compared once per process, so every case runs in a process of its own: with no argument the
// exe runs itself once per case. Windows only (win1), never Wine on the build machine:
//   cmake --build <dir> --target kfc-runtime-test-host-code  &&  <dir>/bin/kfc-runtime-test-host-code.exe
#include <windows.h>

#include "code-inventory/kiln_host_code.h"
#include "code-inventory/resolve_original_call_graph.cpp"

#include <cstdio>
#include <cstdlib>
#include <string>

namespace {
int failures{}, checks{};
void check(bool ok, const char* what) {
    ++checks;
    if (!ok) {
        ++failures;
        std::printf("  FAIL %s\n", what);
    }
}
std::uintptr_t address(const void* p) { return reinterpret_cast<std::uintptr_t>(p); }
template<class F> std::uintptr_t code_address(F f) { return reinterpret_cast<std::uintptr_t>(f); }

// ---- the game ----
__declspec(noinline) unsigned leaf_one(unsigned v) { return v ^ 0x5a5a1234u; }
__declspec(noinline) unsigned leaf_two(unsigned v) { return v * 0x01000193u; }
__declspec(noinline) unsigned helper_fixture(unsigned v) {
    volatile auto a = leaf_one(v);
    volatile auto b = leaf_two(a + 3u);
    return a ^ b ^ 0x77u;
}
__declspec(noinline) unsigned apply_fixture(unsigned v) {
    volatile auto a = leaf_two(v ^ 0x1111u);
    return a + 0x2222u;
}
__declspec(noinline) unsigned place_prop_fixture(unsigned v) {
    volatile auto a = leaf_one(v + 0x10u);
    volatile auto b = apply_fixture(a ^ 0x3333u);
    volatile auto c = leaf_two(b + a);
    volatile auto d = helper_fixture(c ^ 0x4444u);
    volatile auto e = leaf_one(d + 0x55u);
    return a + b * 3u + c * 5u + d * 7u + e;
}
__declspec(noinline) unsigned root_fixture(unsigned v) {
    volatile auto a = place_prop_fixture(v);
    volatile auto b = leaf_two(a + 9u);
    return a ^ b;
}
__declspec(noinline) unsigned clamp_fixture(unsigned v) {
    volatile auto a = leaf_one(v);
    volatile auto b = leaf_two(a > 9999u ? 9999u : a);
    return a + b + 0x6666u;
}
unsigned (*volatile const fixtures[])(unsigned) = {root_fixture, clamp_fixture};

// ---- the host (Kiln): its records, generation and list, as abi/runtime_host.h describes them ----
struct Record { std::uintptr_t at{}; std::vector<std::uint8_t> original, installed; };
std::vector<Record> g_records;
std::atomic<std::uint64_t> g_generation{1};
std::uint64_t KFC_RUNTIME_CALL host_generation() { return g_generation.load(); }
std::size_t KFC_RUNTIME_CALL host_changes(std::uint8_t* out, std::size_t capacity, std::uint64_t* generation) {
    std::vector<const Record*> sorted;
    for (const auto& r : g_records) sorted.push_back(&r);
    std::sort(sorted.begin(), sorted.end(), [](auto* a, auto* b) { return a->at < b->at; });
    std::vector<std::uint8_t> bytes;
    const auto base = address(GetModuleHandleW(nullptr));
    for (const auto* r : sorted) {
        const auto rva = static_cast<std::uint32_t>(r->at - base), size = static_cast<std::uint32_t>(r->installed.size());
        for (int i = 0; i < 4; ++i) bytes.push_back(static_cast<std::uint8_t>(rva >> (8 * i)));
        for (int i = 0; i < 4; ++i) bytes.push_back(static_cast<std::uint8_t>(size >> (8 * i)));
        bytes.insert(bytes.end(), r->original.begin(), r->original.end());
        bytes.insert(bytes.end(), r->installed.begin(), r->installed.end());
    }
    *generation = g_generation.load();
    if (bytes.size() <= capacity && out) std::memcpy(out, bytes.data(), bytes.size());
    return bytes.size();
}
void offer_host() { KilnHostCode::source().Offer(&host_generation, &host_changes); }

void write_code(std::uintptr_t at, const std::uint8_t* bytes, std::size_t size) {
    DWORD previous{}, ignored{};
    VirtualProtect(reinterpret_cast<void*>(at), size, PAGE_EXECUTE_READWRITE, &previous);
    std::memcpy(reinterpret_cast<void*>(at), bytes, size);
    VirtualProtect(reinterpret_cast<void*>(at), size, previous, &ignored);
    FlushInstructionCache(GetCurrentProcess(), reinterpret_cast<void*>(at), size);
}
std::vector<std::uint8_t> live_bytes(std::uintptr_t at, std::size_t n) {
    return {reinterpret_cast<const std::uint8_t*>(at), reinterpret_cast<const std::uint8_t*>(at) + n};
}
// Kiln's order: the record (and the generation) first, then the write. `original` overrides the recorded original.
void kiln_change(std::uintptr_t at, const std::vector<std::uint8_t>& bytes, bool declare = true,
                 const std::vector<std::uint8_t>* original = nullptr) {
    if (declare) {
        g_records.push_back({at, original ? *original : live_bytes(at, bytes.size()), bytes});
        ++g_generation;
    }
    write_code(at, bytes.data(), bytes.size());
}
// Kiln's undo: the original back, then the record goes.
void kiln_undo(std::uintptr_t at) {
    for (auto it = g_records.begin(); it != g_records.end(); ++it)
        if (it->at == at) {
            write_code(at, it->original.data(), it->original.size());
            g_records.erase(it);
            ++g_generation;
            return;
        }
}

std::size_t whole_instructions(std::uintptr_t at, std::size_t need) {
    std::size_t span{};
    while (span < need) {
        const auto length = OriginalCode::instruction_length(reinterpret_cast<const std::uint8_t*>(at + span), 15);
        if (!length) return 0;
        span += length;
    }
    return span;
}
std::uint8_t* allocate_near(std::uintptr_t image, std::size_t image_size) {
    SYSTEM_INFO info{};
    GetSystemInfo(&info);
    const std::uintptr_t step = info.dwAllocationGranularity;
    const auto attempt = [](std::uintptr_t at) {
        return static_cast<std::uint8_t*>(VirtualAlloc(reinterpret_cast<void*>(at), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE));
    };
    for (auto at = (image & ~(step - 1)) - step; at > step && image - at < 0x70000000; at -= step)
        if (auto* page = attempt(at)) return page;
    const auto end = (image + image_size + step - 1) & ~(step - 1);
    for (auto at = end; at - image < 0x70000000; at += step)
        if (auto* page = attempt(at)) return page;
    return nullptr;
}
std::vector<std::uint8_t> jump(std::uintptr_t at, std::size_t span, std::uintptr_t target) {
    std::vector<std::uint8_t> bytes(span, 0x90);
    bytes[0] = 0xe9;
    const auto relative = static_cast<std::int32_t>(static_cast<std::intptr_t>(target) - static_cast<std::intptr_t>(at + 5));
    std::memcpy(bytes.data() + 1, &relative, 4);
    return bytes;
}
// The first instruction boundary at least `skip` bytes into `function`.
std::uintptr_t boundary(std::uintptr_t function, std::size_t skip) {
    auto site = function;
    while (site < function + skip) {
        const auto step = whole_instructions(site, 1);
        if (!step) return 0;
        site += step;
    }
    return site;
}

struct Site { std::uintptr_t at{}; std::vector<std::uint8_t> bytes; };
std::uint8_t* g_stub{};
// The three kinds of change Kiln makes (see the top of this file), prepared but not written.
Site mid_hook(std::size_t skip, std::uintptr_t target_offset) {
    const auto at = boundary(code_address(place_prop_fixture), skip);
    return {at, jump(at, whole_instructions(at, 5), address(g_stub) + target_offset)};
}
Site entry_detour() {
    const auto at = code_address(apply_fixture);
    return {at, jump(at, whole_instructions(at, 5), address(g_stub) + 48)};
}
Site clamp_byte() {
    const auto at = boundary(code_address(clamp_fixture), 4);
    return {at, {static_cast<std::uint8_t>(*reinterpret_cast<const std::uint8_t*>(at) ^ 0x01)}};
}

bool calls(const OriginalCode::Procedure& code, std::uintptr_t callee) {
    return std::find(code.calls.begin(), code.calls.end(), callee) != code.calls.end();
}
// submit_building_prop_spawn.cpp's resolve_contract and validate_code, on the fixtures.
struct Contract { std::uintptr_t helper{}; OriginalCode::CodeEvidence code; std::vector<OriginalFile::Detour> entry_detours; };
bool validate_code(const Contract& c) {
    return OriginalCode::EvidenceUnchanged(c.code) && OriginalCode::DetoursUnchanged(c.entry_detours);
}
bool resolve_contract(Contract& out) {
    const auto root = code_address(root_fixture), wanted = code_address(helper_fixture);
    std::uintptr_t helper{};
    if (!OriginalCode::FindUniqueReachable(root, 2, [&](const OriginalCode::Procedure& code) { return code.entry == wanted; }, helper))
        return false;
    Contract found;
    found.helper = helper;
    OriginalCode::Procedure body, root_body;
    if (!OriginalCode::ReadProcedure(helper, body) || !OriginalCode::AppendEvidence(body, found.code)) return false;
    if (!OriginalCode::ReadProcedure(root, root_body) || !OriginalCode::AppendEvidence(root_body, found.code)) return false;
    bool linked = calls(root_body, helper);
    for (const auto callee : root_body.calls) {
        OriginalCode::Procedure intermediate;
        bool foreign{};
        if (OriginalCode::ReadOriginalProcedure(callee, intermediate, foreign) && calls(intermediate, helper)) {
            if (foreign) {
                if (!intermediate.entry_detour) return false;
                found.entry_detours.push_back(*intermediate.entry_detour);
            } else if (!OriginalCode::AppendEvidence(intermediate, found.code)) return false;
            linked = true;
        }
    }
    if (!linked || !validate_code(found)) return false;
    out = std::move(found);
    return true;
}
bool file_accepted() { return OriginalCode::file_image().matched && OriginalCode::file_image().usable.load(); }
bool place_prop_held() {
    const auto& im = OriginalCode::image();
    return OriginalCode::file_image().held.contains(static_cast<std::uint32_t>(code_address(place_prop_fixture) - im.base));
}
// What the reader shows at `site`: the file's bytes (true) or the change (false).
bool reads_as_file(const Site& site, const std::vector<std::uint8_t>& original) {
    OriginalCode::Procedure code;
    const auto& im = OriginalCode::image();
    std::vector<std::uint8_t> seen(site.bytes.size());
    return im.Read(static_cast<std::uint32_t>(site.at - im.base), seen.data(), seen.size()) && seen == original;
}

// ---- the cases ----
struct Prepared { Site first, second, entry, clamp; std::vector<std::uint8_t> first_file, second_file, entry_file, clamp_file; };
Prepared prepare() {
    Prepared p{mid_hook(16, 0), {}, entry_detour(), clamp_byte()};
    p.second = mid_hook(static_cast<std::size_t>(p.first.at + p.first.bytes.size() - code_address(place_prop_fixture)) + 8, 16);
    p.first_file = live_bytes(p.first.at, p.first.bytes.size());
    p.second_file = live_bytes(p.second.at, p.second.bytes.size());
    p.entry_file = live_bytes(p.entry.at, p.entry.bytes.size());
    p.clamp_file = live_bytes(p.clamp.at, p.clamp.bytes.size());
    return p;
}
void apply(const Prepared& p, bool declare) {
    for (const Site* s : {&p.first, &p.second, &p.entry, &p.clamp}) kiln_change(s->at, s->bytes, declare);
}

// Kiln's changes on the walk and the in-place byte, all declared before the file is first read: the file is accepted,
// nothing is held, and the contract resolves and validates (both mid hooks sit in the caller the contract captures).
void case_accepted() {
    const auto p = prepare();
    offer_host();
    apply(p, true);
    Contract c;
    check(resolve_contract(c), "the contract resolves with Kiln's mid hooks, entry detour and in-place byte declared");
    check(file_accepted(), "the executable file is accepted");
    check(!place_prop_held(), "the mid-hooked caller is not held");
    check(c.entry_detours.empty(), "no entry detour recorded (Kiln's are read as the file's)");
    check(validate_code(c), "validate_code");
    OriginalCode::Procedure code;
    bool foreign{true};
    check(OriginalCode::ReadOriginalProcedure(code_address(place_prop_fixture), code, foreign) && !foreign &&
              calls(code, code_address(helper_fixture)) && calls(code, code_address(apply_fixture)),
          "the caller reads as the file has it, with its real callees");
    check(OriginalCode::ReadProcedure(code_address(apply_fixture), code) && calls(code, code_address(leaf_two)),
          "the entry-detoured function reads live as the file has it");
    check(reads_as_file(p.first, p.first_file) && reads_as_file(p.clamp, p.clamp_file), "the changed bytes read as the file's");
    check(live_bytes(p.first.at, p.first.bytes.size()) == p.first.bytes, "...while Kiln's bytes stay in memory");
}

// The same changes undeclared (the host offers an empty list): judged exactly as before: the in-place byte refuses
// the file, the entry-detoured function cannot be read live, the contract does not resolve (Pawz's second report).
void case_undeclared() {
    const auto p = prepare();
    offer_host();
    apply(p, false);
    Contract c;
    check(!resolve_contract(c), "no contract with undeclared changes");
    check(!OriginalCode::file_image().matched, "the executable file is refused");
}

// Only the mid hooks, undeclared: the file is accepted but the caller is held, so the walk refuses it (the third try:
// a fresh start with the stack guard off still had kiln-gameplay's mid hooks on PlaceProp).
void case_undeclared_mid() {
    const auto p = prepare();
    offer_host();
    kiln_change(p.first.at, p.first.bytes, false);
    kiln_change(p.second.at, p.second.bytes, false);
    Contract c;
    check(!resolve_contract(c), "no contract with undeclared mid hooks");
    check(file_accepted() && place_prop_held(), "the file is accepted, the mid-hooked caller held");
}

// Declared, but Kiln's original bytes are not the file's (Kiln changed code another module had changed first, as its
// raw link over Elemental Armaments' patch on FxUpdate): those are not accepted and are judged as before; the changes
// whose records match the file still read as the file's.
void case_mismatch_original() {
    const auto p = prepare();
    offer_host();
    auto wrong_mid = p.first_file, wrong_clamp = p.clamp_file;
    wrong_mid[1] ^= 0x80;
    wrong_clamp[0] ^= 0x80;
    kiln_change(p.first.at, p.first.bytes, true, &wrong_mid);
    kiln_change(p.second.at, p.second.bytes, true);
    kiln_change(p.entry.at, p.entry.bytes, true);
    kiln_change(p.clamp.at, p.clamp.bytes, true, &wrong_clamp);
    Contract c;
    check(!resolve_contract(c), "no contract when a declared original on the walk differs from the file");
    check(!OriginalCode::file_image().matched, "the executable file is refused at the in-place byte whose record differs");
    check(!reads_as_file(p.first, p.first_file), "the mid hook whose record differs reads as it is");
    check(reads_as_file(p.second, p.second_file), "the other mid hook still reads as the file's");
}

// Another module's in-place patch elsewhere (no record, like Elemental Armaments' on FxUpdate) refuses the file exactly
// as before (live-only resolution), and Kiln's own declared changes on the walk still read as the file's there, so they
// add nothing to that refusal: the contract resolves.
void case_foreign_elsewhere() {
    const auto p = prepare();
    offer_host();
    for (const Site* s : {&p.first, &p.second, &p.entry}) kiln_change(s->at, s->bytes, true);
    kiln_change(p.clamp.at, p.clamp.bytes, false);
    Contract c;
    check(!OriginalCode::file_image().matched, "the executable file is refused at the foreign byte, as before");
    check(resolve_contract(c) && validate_code(c), "the contract resolves: Kiln's changes on the walk read as the file's");
    check(!reads_as_file(p.clamp, p.clamp_file), "the foreign byte reads as it is");
}

// Declared, but another module wrote over Kiln's bytes afterwards (its own jump over Kiln's mid hook): not accepted.
void case_mismatch_installed() {
    const auto p = prepare();
    offer_host();
    apply(p, true);
    auto other = p.first.bytes;
    const std::int32_t relative = static_cast<std::int32_t>(address(g_stub) + 64 - (p.first.at + 5));
    std::memcpy(other.data() + 1, &relative, 4);
    write_code(p.first.at, other.data(), other.size());  // a foreign write: no record
    Contract c;
    check(!resolve_contract(c), "no contract when another module wrote over a declared change");
    check(file_accepted() && place_prop_held(), "the caller holding the foreign jump is held, as before");
}

// Nothing changed at the first read; then Kiln changes code the contract holds as evidence (a setting switched on
// mid-session). validate_code stays true; an undeclared change there makes it false; Kiln's undo keeps it true.
void case_late() {
    const auto p = prepare();
    offer_host();
    Contract c;
    check(resolve_contract(c), "the contract resolves before any change");
    check(file_accepted(), "the executable file is accepted");
    kiln_change(p.first.at, p.first.bytes, true);
    kiln_change(p.second.at, p.second.bytes, true);
    check(validate_code(c), "Kiln's mid hooks in the captured caller, written after resolve: validate_code stays true");
    const auto in_helper = boundary(code_address(helper_fixture), 6);
    const Site helper_hook{in_helper, jump(in_helper, whole_instructions(in_helper, 5), address(g_stub) + 80)};
    const auto helper_file = live_bytes(helper_hook.at, helper_hook.bytes.size());
    g_records.push_back({helper_hook.at, helper_file, helper_hook.bytes});  // recorded, not yet written (Kiln's order)
    ++g_generation;
    check(validate_code(c), "a change recorded but not yet written: still true");
    write_code(helper_hook.at, helper_hook.bytes.data(), helper_hook.bytes.size());
    check(validate_code(c), "...and once written into the helper: still true");
    Contract again;
    check(resolve_contract(again) && validate_code(again), "the contract resolves again with them in place");
    kiln_change(p.clamp.at, p.clamp.bytes, true);
    check(validate_code(c), "the in-place byte switched on later elsewhere: still true");
    const auto in_root = boundary(code_address(root_fixture), 4);
    const auto root_file = live_bytes(in_root, 1);
    const std::vector<std::uint8_t> flipped{static_cast<std::uint8_t>(root_file[0] ^ 0x01)};
    write_code(in_root, flipped.data(), 1);  // another module's byte in the captured root
    check(!validate_code(c), "an undeclared change in the evidence: false");
    write_code(in_root, root_file.data(), 1);
    check(validate_code(c), "...true again once it is gone");
    kiln_undo(p.first.at);
    kiln_undo(helper_hook.at);
    check(validate_code(c), "Kiln's undo: still true");
    KilnHostCode::source().Offer(nullptr, nullptr);
    check(!validate_code(c), "the host gone with a mid hook still in place: judged as before (false)");
}

struct Case { const char* name; void (*run)(); };
const Case kCases[] = {
    {"accepted", &case_accepted},
    {"undeclared", &case_undeclared},
    {"undeclared-mid", &case_undeclared_mid},
    {"mismatch-original", &case_mismatch_original},
    {"foreign-elsewhere", &case_foreign_elsewhere},
    {"mismatch-installed", &case_mismatch_installed},
    {"late", &case_late},
};

int run_case(const char* name) {
    const auto& im = OriginalCode::image();
    g_stub = allocate_near(im.base, im.size);
    if (!g_stub || fixtures[0] != root_fixture) { std::printf("  FAIL setup\n"); return 1; }
    std::memset(g_stub, 0xc3, 4096);
    for (const auto& c : kCases)
        if (!std::strcmp(c.name, name)) {
            c.run();
            std::printf("%s %s (%d checks, %d failed)\n", failures ? "FAIL" : "ok", name, checks, failures);
            return failures ? 1 : 0;
        }
    std::printf("unknown case %s\n", name);
    return 2;
}
}  // namespace

namespace NamedServiceImplementation {
bool copy(void* to, const void* from, std::size_t size) {
    __try { std::memcpy(to, from, size); }
    __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
    return true;
}
bool executable_callback(std::uintptr_t at) {
    MEMORY_BASIC_INFORMATION page{};
    if (!at || VirtualQuery(reinterpret_cast<const void*>(at), &page, sizeof(page)) != sizeof(page) ||
        page.State != MEM_COMMIT || page.Type != MEM_IMAGE || page.AllocationBase != GetModuleHandleW(nullptr)) return false;
    return page.Protect == PAGE_EXECUTE || page.Protect == PAGE_EXECUTE_READ;
}
}  // namespace NamedServiceImplementation

int main(int argc, char** argv) {
    if (argc == 2) return run_case(argv[1]);
    wchar_t self[MAX_PATH]{};
    if (!GetModuleFileNameW(nullptr, self, MAX_PATH)) return 2;
    int failed{};
    for (const auto& c : kCases) {
        std::wstring line = L"\"" + std::wstring(self) + L"\" ";
        for (const char* ch = c.name; *ch; ++ch) line += static_cast<wchar_t>(*ch);
        STARTUPINFOW si{};
        si.cb = sizeof si;
        PROCESS_INFORMATION pi{};
        std::fflush(stdout);
        if (!CreateProcessW(nullptr, line.data(), nullptr, nullptr, TRUE, 0, nullptr, nullptr, &si, &pi)) {
            std::printf("FAIL %s: could not start\n", c.name);
            ++failed;
            continue;
        }
        WaitForSingleObject(pi.hProcess, INFINITE);
        DWORD code = 1;
        GetExitCodeProcess(pi.hProcess, &code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        if (code) ++failed;
    }
    std::printf("%s: %d of %zu cases failed\n", failed ? "FAILED" : "ALL PASSED", failed, std::size(kCases));
    return failed ? 1 : 0;
}
