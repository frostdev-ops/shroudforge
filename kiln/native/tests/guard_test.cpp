// SPDX-License-Identifier: MIT
// Kiln layer: the runtime's guards (modules/game-runtime/native/guarded_access.h) as the runtime is built, over memory
// that is not there. Linked from the runtime's own objects, so the functions below are the DLL's. Before
// 0.2.0-dev.33.34 clang-cl left the guard out of most of them and the first case ended the process (KR-RDEN).
// Every case runs in a process of its own, so one fault does not hide the rest:
//   cmake --build <dir> --target kfc-runtime-test-guards && wine <dir>/bin/kfc-runtime-test-guards.exe
#include "abi/runtime_api.h"
#include "building/building_request_state.h"
#include "ecs/registry/component_discovery_state.h"
#include "engine-context/engine_context_state.h"
#include "engine-context/observe_entity_manager.h"
#include "impact/owned_operation_arguments.h"
#include "loaded-resources/loaded_resource_state.h"
#include "named-services/named_service_contract.h"
#include "player-input/world_cursor_state.h"
#include "voxels/voxel_request.h"
#include "../../abi/guard_fault.h"

#include <cstdio>
#include <cstring>
#include <map>
#include <string>
#include <vector>

namespace {
constexpr std::size_t Page = 4096;
int failures{};

void check(bool ok, const char* what) {
    if (!ok) {
        ++failures;
        std::printf("  FAIL %s\n", what);
    }
}

std::uintptr_t address(const void* p) { return reinterpret_cast<std::uintptr_t>(p); }

// Three pages of which the middle one was given back, as the game gives back memory the runtime still has the address of.
struct Edge {
    std::uint8_t* first{static_cast<std::uint8_t*>(VirtualAlloc(nullptr, 3 * Page, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE))};
    std::uint8_t* gone{first + Page};
    Edge() {
        std::memset(first, 0x5a, 3 * Page);
        VirtualFree(gone, Page, MEM_DECOMMIT);
    }
};

void copies() {
    Edge edge;
    std::uint8_t out[512]{};
    check(EcsImplementation::read_bytes(address(edge.first), out, 64) && out[63] == 0x5a, "read_bytes reads what is there");
    check(!EcsImplementation::read_bytes(address(edge.gone) - 64, out, 256), "read_bytes across the edge of a freed page");
    check(!EcsImplementation::read_bytes(address(edge.gone), out, 8), "read_bytes of a freed page");
    check(!EcsImplementation::guarded_copy(edge.gone, out, 8), "guarded_copy into a freed page");
    check(!EngineContextImplementation::read_span(address(edge.gone) - 4, out, 16), "engine read_span");
    std::uint64_t value{};
    check(!EngineContextImplementation::read(address(edge.gone) - 4, value), "engine read<T>");
    check(!NamedServiceImplementation::read(address(edge.gone) - 4, value), "named service read<T>");
    check(!NamedServiceImplementation::copy(out, edge.gone, 16), "named service copy");
    check(!ResourceImplementation::copy_expected_snapshot(edge.gone, out, 16), "copy_expected_snapshot");
    check(!ResourceImplementation::snapshot_matches(address(edge.gone), out, 16), "snapshot_matches");
    check(!WorldRuntime::Implementation::copy_cursor_safely(edge.gone, out), "copy_cursor_safely");
}

void outputs() {
    Edge edge;
    auto* gone_count = reinterpret_cast<std::size_t*>(edge.gone);
    const std::uint32_t values[2]{1, 2};
    std::uint32_t taken[2]{};
    std::size_t count{7};
    check(!ResourceImplementation::set_batch_count(gone_count, 1), "set_batch_count");
    check(!ResourceImplementation::publish_scalar_batch(values, 2, reinterpret_cast<std::uint32_t*>(edge.gone), &count) &&
        count == 7, "publish_scalar_batch: the rows are not there");
    check(!ResourceImplementation::publish_scalar_batch(values, 2, taken, gone_count), "publish_scalar_batch: the count is not there");
    check(!ResourceImplementation::publish_resource_id({}, reinterpret_cast<KfcRuntimeResourceId*>(edge.gone)), "publish_resource_id");
    check(KfcRuntimeImpactCompareEntityIds(1, 1, 1, edge.gone) == 2, "compare entity ids: an output that is not there");
}

void locks() {
    Edge edge;
    for (const std::size_t width : {1u, 2u, 4u, 8u}) {
        std::uint64_t observed{};
        check(!ResourceImplementation::compare_exchange_bits(address(edge.gone), width, 0, 1, observed), "compare_exchange_bits");
    }
    check(!EngineContextImplementation::try_shared(address(edge.gone)), "try_shared");
    check(!EngineContextImplementation::try_exclusive(address(edge.gone)), "try_exclusive");
    EngineContextImplementation::release_shared(address(edge.gone));
    EngineContextImplementation::release_exclusive(address(edge.gone));
    auto* lock = reinterpret_cast<volatile LONG*>(edge.first);
    *lock = 0;
    check(EngineContextImplementation::try_shared(address(edge.first)) && *lock == 1, "try_shared takes a lock that is there");
    EngineContextImplementation::release_shared(address(edge.first));
    check(*lock == 0 && EngineContextImplementation::try_exclusive(address(edge.first)) && *lock != 0, "release and take alone");
    EngineContextImplementation::release_exclusive(address(edge.first));
    check(*lock == 0, "release_exclusive");
}

__declspec(noinline) void __fastcall faulting_tracker(std::uintptr_t, std::uintptr_t, std::uintptr_t at, std::uint16_t, std::uint8_t) {
    *reinterpret_cast<volatile std::uint32_t*>(at) = 1;
}

void hooks_and_calls() {
    Edge edge;
    std::printf("step observe 1\n"); std::fflush(stdout);
    GameThreadDispatcher::ObserveExecutionView(edge.gone, false);
    std::printf("step observe 2\n"); std::fflush(stdout);
    GameThreadDispatcher::ObserveExecutionView(edge.gone - 4, true);
    // the original functions are calls into the game: a bad address stands for one that faults
    std::printf("step safe_destroy\n"); std::fflush(stdout);
    check(!WorldRuntime::Implementation::safe_destroy(reinterpret_cast<WorldRuntime::Implementation::NativeDestroy>(edge.gone),
        nullptr, nullptr, nullptr, 0), "safe_destroy");
    std::printf("step safe_read\n"); std::fflush(stdout);
    check(!WorldRuntime::Implementation::safe_read(reinterpret_cast<WorldRuntime::Implementation::NativeRead>(edge.gone),
        nullptr, nullptr, nullptr, 0, nullptr), "safe_read");
    std::printf("step tracking_call\n"); std::fflush(stdout);
    std::array<std::uint8_t, 33> code{};
    std::memcpy(code.data(), reinterpret_cast<const void*>(&faulting_tracker), code.size());
    check(!EngineContextImplementation::tracking_call(address(reinterpret_cast<const void*>(&faulting_tracker)), code, 0, 0,
        address(edge.gone), 0), "tracking_call");
    std::printf("step invoke\n"); std::fflush(stdout);
    void* returned{};
    check(!ImpactRuntime::OwnedVm::Invoke(address(edge.gone), nullptr, nullptr, nullptr, returned), "owned operation Invoke");
}

// The registry search of the main menu: it asks what a region is, then copies it in pieces, and another thread gives a
// page back in between. The search goes on behind the page and with the next region.
void registry_search() {
    auto* one = static_cast<std::uint8_t*>(VirtualAlloc(nullptr, 16 * Page, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE));
    auto* two = static_cast<std::uint8_t*>(VirtualAlloc(nullptr, 16 * Page, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE));
    auto* low = one < two ? one : two;
    auto* high = one < two ? two : one;
    bool given_back{};
    const ComponentRegistry::Discovery::RegionQuery query = [&](std::uintptr_t cursor, MEMORY_BASIC_INFORMATION& memory) {
        memory = {};
        const auto region = [&](std::uintptr_t end, bool committed) {
            memory.BaseAddress = reinterpret_cast<void*>(cursor);
            memory.RegionSize = end - cursor;
            memory.State = committed ? MEM_COMMIT : MEM_FREE;
            memory.Type = committed ? MEM_PRIVATE : 0;
            memory.Protect = committed ? PAGE_READWRITE : PAGE_NOACCESS;
            return true;
        };
        if (cursor < address(low)) return region(address(low), false);
        if (cursor < address(low) + 16 * Page) {
            region(address(low) + 16 * Page, true);
            if (!given_back) VirtualFree(low + 5 * Page, Page, MEM_DECOMMIT); // after the answer, before the copy
            given_back = true;
            return true;
        }
        if (cursor < address(high)) return region(address(high), false);
        if (cursor < address(high) + 16 * Page) return region(address(high) + 16 * Page, true);
        return false;
    };
    const ComponentRegistry::Discovery::ResidentQuery resident = [](PSAPI_WORKING_SET_EX_INFORMATION* pages, std::size_t count) {
        for (std::size_t i = 0; i < count; ++i) pages[i].VirtualAttributes.Valid = 1;
        return true;
    };
    unsigned faulted{};
    bool behind_the_page{}, next_region{};
    const ComponentRegistry::Reader read = [&](std::uintptr_t source, void* destination, std::size_t size) {
        const bool ok = EcsImplementation::read_bytes(source, destination, size);
        if (!ok) ++faulted;
        if (ok && source == address(low) + 6 * Page) behind_the_page = true;
        if (ok && source == address(high)) next_region = true;
        return ok;
    };
    const ComponentRegistry::Discovery::Validator validate = [](const ComponentRegistry::Snapshot&, std::string&) { return false; };
    ComponentRegistry::Discovery discovery;
    ComponentRegistry::Snapshot snapshot;
    for (int tick = 0; tick < 100 && !discovery.Status().completed_passes; ++tick)
        discovery.Tick(address(GetModuleHandleW(nullptr)), 0x100000, read, validate, snapshot, query,
            std::chrono::milliseconds(250), resident);
    check(faulted >= 1, "a copy of the search did meet the page that was given back");
    check(behind_the_page, "the search goes on behind the page");
    check(next_region, "the search goes on with the next region");
    check(discovery.Status().completed_passes == 1, "the search finishes its pass");
}

// What Kiln's log gets (kiln/abi/guard_fault.h): the first fault of each guard, once.
void notes() {
    Edge edge;
    KfcRuntimeGuardFault fault{sizeof(KfcRuntimeGuardFault)};
    std::uint8_t out[16]{};
    check(!KfcRuntimeNextGuardFault(&fault), "nothing to say before a fault");
    check(EcsImplementation::read_bytes(address(edge.first), out, 8) && !KfcRuntimeNextGuardFault(&fault), "a good read says nothing");
    for (int again = 0; again < 3; ++again) EcsImplementation::read_bytes(address(edge.gone), out, 8);
    ResourceImplementation::set_batch_count(reinterpret_cast<std::size_t*>(edge.gone), 1);
    WorldRuntime::Implementation::safe_destroy(reinterpret_cast<WorldRuntime::Implementation::NativeDestroy>(edge.gone),
        nullptr, nullptr, nullptr, 0);
    KfcRuntimeGuardFault other{sizeof(KfcRuntimeGuardFault) - 8};
    check(!KfcRuntimeNextGuardFault(&other) && !KfcRuntimeNextGuardFault(nullptr), "a size it does not know");
    std::map<std::string, KfcRuntimeGuardFault> said;
    while (said.size() < 100 && KfcRuntimeNextGuardFault(&fault)) said.emplace(fault.guard, fault);
    for (const auto& [guard, one] : said) std::printf("  note %s 0x%X\n", guard.c_str(), one.code);
    check(said.size() == 3, "three guards, one note each");
    const auto& read = said["EcsImplementation::guarded_copy"];
    const auto base = address(GetModuleHandleW(nullptr));
    MEMORY_BASIC_INFORMATION memory{};
    check(read.code == 0xC0000005 && read.params == 2 && read.info[0] == 0 && read.info[1] == address(edge.gone) &&
        VirtualQuery(reinterpret_cast<const void*>(read.address), &memory, sizeof(memory)) &&
        address(memory.AllocationBase) == base, "the read: its address, from the runtime's own code");
    const auto& write = said["ResourceImplementation::set_batch_count"];
    check(write.code == 0xC0000005 && write.info[0] == 1 && write.info[1] == address(edge.gone), "the write");
    check(said["WorldRuntime::Implementation::safe_destroy"].address == address(edge.gone), "the game function's address");
    EcsImplementation::read_bytes(address(edge.gone), out, 8);
    check(!KfcRuntimeNextGuardFault(&fault), "said once");
}

// a fault no guard took: where, as offsets into this exe (its .map names them)
LONG WINAPI report_fault(EXCEPTION_POINTERS* fault) {
    const auto base = address(GetModuleHandleW(nullptr));
    const auto* record = fault->ExceptionRecord;
    std::printf("  fault 0x%lX at +0x%llX, address 0x%llX\n", record->ExceptionCode,
        static_cast<unsigned long long>(address(record->ExceptionAddress) - base),
        static_cast<unsigned long long>(record->NumberParameters > 1 ? record->ExceptionInformation[1] : 0));
    void* frames[16]{};
    const auto count = CaptureStackBackTrace(0, 16, frames, nullptr);
    for (unsigned i = 0; i < count; ++i)
        std::printf("  frame +0x%llX\n", static_cast<unsigned long long>(address(frames[i]) - base));
    std::fflush(stdout);
    return 1;  // the handler: the process ends with the fault's code
}

struct Case { const char* name; void (*run)(); };
constexpr Case cases[]{{"copies", copies}, {"outputs", outputs}, {"locks", locks}, {"calls", hooks_and_calls},
    {"registry-search", registry_search}, {"notes", notes}};
}

int main(int argc, char** argv) {
    if (argc > 1) {
        for (const auto& one : cases) if (!std::strcmp(one.name, argv[1])) {
            SetUnhandledExceptionFilter(report_fault);
            one.run();
            std::fflush(stdout);
            return failures ? 1 : 0;
        }
        std::printf("no case %s\n", argv[1]);
        return 2;
    }
    wchar_t self[MAX_PATH]{};
    GetModuleFileNameW(nullptr, self, MAX_PATH);
    int bad{};
    for (const auto& one : cases) {
        std::wstring line = L"\"" + std::wstring(self) + L"\" " + std::wstring(one.name, one.name + std::strlen(one.name));
        STARTUPINFOW startup{sizeof(startup)};
        PROCESS_INFORMATION process{};
        DWORD code{~0u};
        std::fflush(stdout);
        if (CreateProcessW(nullptr, line.data(), nullptr, nullptr, TRUE, 0, nullptr, nullptr, &startup, &process)) {
            if (WaitForSingleObject(process.hProcess, 60000) != WAIT_OBJECT_0) TerminateProcess(process.hProcess, 3);
            WaitForSingleObject(process.hProcess, 5000);
            GetExitCodeProcess(process.hProcess, &code);
            CloseHandle(process.hProcess);
            CloseHandle(process.hThread);
        }
        std::printf("%s %s (exit 0x%lX)\n", code ? "FAIL" : "PASS", one.name, code);
        if (code) ++bad;
    }
    std::printf("guards: %d of %d case(s) failed\n", bad, static_cast<int>(std::size(cases)));
    return bad ? 1 : 0;
}
