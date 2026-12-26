#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Kiln layer (0.2.0-dev.33.34): are the runtime's guards in the built kfc-runtime.dll?
#
# clang-cl covers only the calls written in a __try (modules/game-runtime/native/guarded_access.h): a guard around plain
# memory instructions is silently left out, and the fault it was for stops every ShroudForge mod. This checks both sides:
#   1. the sources: every __try the DLL is built from is in GUARDS below, and holds no raw memory access;
#   2. the DLL: every function in GUARDS has a structured exception handler with a scope in its unwind data, and a
#      filter that notes the fault for Kiln's log (kiln/abi/guard_fault.h).
# kiln/build.sh runs it on every build.
#   python3 -I kiln/check-guards.py <kfc-runtime.dll> [<kfc-runtime.map>] [--dll-only]
# The map (lld-link /map, kiln/native/CMakeLists.txt) defaults to the DLL's name with .map. --dll-only skips the sources.
import pathlib
import re
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# what kfc-runtime.dll is compiled from
SOURCES = ("modules/game-runtime/native", "modules/game-profile-discovery", "modules/transport/native")
NATIVE = "modules/game-runtime/native/"

WORLD = "Implementation@WorldRuntime"
ENGINE = "EngineContextImplementation"
RESOURCE = "ResourceImplementation"
# a new __try: write its body as calls (guarded_access.h), give its function __declspec(noinline) and name it here.
# file -> [(function, its namespace as the compiler spells it, inner first; "" is the global one)]; "<>" is a template.
GUARDS = {
    "building/finish_building.cpp": [("native_finish", WORLD)],
    "building/remove_building_prop.cpp": [("safe_destroy", WORLD)],
    "building/run_building_requests.cpp": [("execute_entity_request", WORLD)],
    "ecs/read_entity_membership.cpp": [("guarded_copy", "EcsImplementation")],
    "engine-context/engine_context_state.h": [("read<>", ENGINE)],
    "engine-context/lock_scene_access.cpp": [(n, ENGINE) for n in (
        "try_shared", "try_exclusive", "release_shared", "release_exclusive", "tracking_call")],
    "engine-context/observe_entity_manager.cpp": [("ObserveExecutionView", "GameThreadDispatcher")],
    "engine-context/resolve_engine_owners.cpp": [("read_span", ENGINE)],
    "impact/compare_entity_ids.cpp": [("readable_output", ""), ("publish", "")],
    "impact/owned_operation_arguments.h": [("Invoke", "OwnedVm@ImpactRuntime")],
    "impact/submit_building_prop_spawn.cpp": [("invoke", "ImpactRuntime")],
    "loaded-resources/compare_exchange_resource_scalar.cpp": [(n, RESOURCE) for n in (
        "compare_exchange_bits", "copy_expected_snapshot", "snapshot_matches")],
    "loaded-resources/resolve_loaded_resource.cpp": [(n, RESOURCE) for n in (
        "set_batch_count", "publish_scalar_batch", "publish_resource_id")],
    "named-services/named_service_contract.h": [("read<>", "NamedServiceImplementation")],
    "named-services/read_and_update_named_service.cpp": [("copy", "NamedServiceImplementation")],
    "player-input/apply_building_input.cpp": [("apply", "")],
    "player-input/sample_world_cursor.cpp": [("copy_cursor_safely", WORLD)],
    "voxels/read_and_write_voxels.cpp": [("safe_read", WORLD)],
    "voxels/read_registered_voxel_grid.cpp": [(n, "RegisteredVoxelGrid@WorldRuntime") for n in (
        "acquire_world_reader", "release_world_reader", "invoke_origin", "invoke_ready", "invoke_read")],
    "voxels/write_registered_voxel_grid.cpp": [("invoke_write", "RegisteredVoxelGrid@WorldRuntime")],
}
HANDLERS = ("__C_specific_handler", "__GSHandlerCheck_SEH")
# what a __try body must not write itself: these become instructions without a handler
RAW = re.compile(r"\b(?:mem(?:cpy|move|cmp|set)|_?Interlocked\w*|__movs\w*|__stos\w*)\b"
                 r"|(?:[=({;,!&|?:+\-]|\breturn)\s*\*(?![/=])|^\s*\*|\]")
# a call in a __try body, and what may be called there: a pointer to the game's function, or guarded_access.h
CALL = re.compile(r"([A-Za-z_][\w:]*)\s*(?:<[^<>;()]*>)?\s*\(")
PLAIN = {"function", "reinterpret_cast", "static_cast", "sizeof"}


def code_only(text):
    """The source without comments and string literals."""
    return re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\'',
                  lambda m: " " if m.group()[0] == "/" else '""', text, flags=re.S)


def body_at(code, start):
    opened = code.index("{", start)
    depth = 0
    for at in range(opened, len(code)):
        depth += {"{": 1, "}": -1}.get(code[at], 0)
        if not depth:
            return code[opened + 1:at]
    raise ValueError("unbalanced __try")


def check_sources(problems):
    found = {}
    for top in SOURCES:
        for path in sorted((ROOT / top).rglob("*")):
            relative = path.relative_to(ROOT).as_posix()
            if path.suffix not in (".c", ".cc", ".cpp", ".h", ".hpp", ".inl") or "/json/" in relative or "/tests/" in relative:
                continue
            code = code_only(path.read_text(encoding="utf-8", errors="replace"))
            guards = [m.start() for m in re.finditer(r"\b__try\b", code)]
            if not guards:
                continue
            name = relative.removeprefix(NATIVE)
            found[name] = len(guards)
            for start in guards:
                body, line = body_at(code, start), code.count("\n", 0, start) + 1
                raw = RAW.search(body)
                if raw:
                    problems.append(f"{relative}:{line}: this __try reads or writes memory itself ({raw.group().strip()!r}): "
                                    "clang-cl gives that no handler; call a function of guarded_access.h")
                for called in CALL.findall(body):
                    if called not in PLAIN and not called.startswith("KilnGuarded::"):
                        problems.append(f"{relative}:{line}: this __try calls {called} by name: the compiler may move its "
                                        "reads in front of the guard; call it through KilnGuarded::unseen")
    for name in sorted(set(found) | set(GUARDS)):
        have, want = found.get(name, 0), len(GUARDS.get(name, ()))
        if have != want:
            problems.append(f"{name}: {have} __try in the source, {want} in GUARDS (kiln/check-guards.py)")


class Image:
    def __init__(self, path):
        self.data = pathlib.Path(path).read_bytes()
        pe = self.u32(0x3C)
        if self.data[pe:pe + 4] != b"PE\0\0":
            raise SystemExit(f"{path}: not a PE file")
        sections, optional = struct.unpack_from("<H", self.data, pe + 6)[0], struct.unpack_from("<H", self.data, pe + 20)[0]
        header = pe + 24
        self.base = struct.unpack_from("<Q", self.data, header + 24)[0]
        self.sections = []
        for i in range(sections):
            size, start, raw_size, raw = struct.unpack_from("<4I", self.data, header + optional + 40 * i + 8)
            self.sections.append((start, max(size, raw_size), raw))
        table, length = struct.unpack_from("<2I", self.data, header + 112 + 8 * 3)  # exception directory
        at = self.offset(table)
        self.functions = {}
        for i in range(length // 12):
            begin, end, unwind = struct.unpack_from("<3I", self.data, at + 12 * i)
            self.functions[begin] = (end, unwind)

    def u32(self, at):
        return struct.unpack_from("<I", self.data, at)[0]

    def offset(self, rva):
        for start, size, raw in self.sections:
            if start <= rva < start + size:
                return rva - start + raw
        raise ValueError(f"no section holds RVA 0x{rva:X}")

    def guard_of(self, rva, handlers):
        """None: the function at rva has a handler of ours with a scope inside it. Otherwise what is wrong."""
        if rva not in self.functions:
            return "no unwind data"
        end, unwind = self.functions[rva]
        at = self.offset(unwind)
        flags, codes = self.data[at] >> 3, self.data[at + 2]
        if not flags & 1:
            return "no exception handler"
        at += 4 + 2 * (codes + (codes & 1))
        if self.u32(at) not in handlers:
            return "its handler is not a structured exception handler"
        scopes = self.u32(at + 4)
        if not 0 < scopes < 256:
            return "no guarded scope"
        for i in range(scopes):
            first, last = self.u32(at + 8 + 16 * i), self.u32(at + 12 + 16 * i)
            if not rva <= first < last <= end:
                return "a guarded scope outside the function"
            if self.u32(at + 16 + 16 * i) == 1:  # EXCEPTION_EXECUTE_HANDLER itself instead of a filter function
                return "it takes a fault without noting it: include guarded_access.h in front of the __try"
        return None


def read_map(path, base):
    symbols = []
    for line in pathlib.Path(path).read_text(encoding="utf-8", errors="replace").splitlines():
        match = re.match(r"\s*[0-9a-fA-F]{4}:[0-9a-fA-F]{8}\s+(\S+)\s+([0-9a-fA-F]{16})\b", line)
        if match:
            symbols.append((match.group(1), int(match.group(2), 16) - base))
    return symbols


def pattern(function, space):
    scope = r"(?:\?A0x[0-9A-Fa-f]+@)?" + (re.escape(space) + "@" if space else "")
    if function.endswith("<>"):
        return re.compile(r"\?\?\$" + function[:-2] + r"@.*@" + re.escape(space) + r"@@YA")
    return re.compile(r"\?" + function + "@" + scope + "@")


def check_dll(dll, map_file, problems):
    image = Image(dll)
    symbols = read_map(map_file, image.base)
    handlers = {rva for name, rva in symbols if name in HANDLERS}
    if not handlers:
        problems.append(f"{map_file}: no {HANDLERS[0]}: not the map of this DLL, or no guard at all")
    guarded = set()
    for entries in GUARDS.values():
        for function, space in entries:
            match = pattern(function, space)
            found = {(name, rva) for name, rva in symbols if match.match(name)}
            label = f"{space.replace('@', ' in ') or 'global'}: {function}"
            if not found:
                problems.append(f"{label}: not in the DLL (renamed, or inlined: __declspec(noinline))")
            for name, rva in sorted(found):
                wrong = image.guard_of(rva, handlers)
                if wrong:
                    problems.append(f"{label} at +0x{rva:X}: {wrong} ({name})")
                else:
                    guarded.add(rva)
    return len(guarded)


def main(argv):
    paths = [a for a in argv if not a.startswith("--")]
    if not 1 <= len(paths) <= 2 or set(argv) - set(paths) - {"--dll-only"}:
        raise SystemExit("usage: check-guards.py <kfc-runtime.dll> [<kfc-runtime.map>] [--dll-only]")
    dll = paths[0]
    map_file = paths[1] if len(paths) > 1 else str(pathlib.Path(dll).with_suffix(".map"))
    problems = []
    if "--dll-only" not in argv:
        check_sources(problems)
    if not pathlib.Path(map_file).is_file():
        problems.append(f"{map_file}: no linker map, so the DLL's guards cannot be looked up (the link writes both: "
                        "delete the DLL and build again)")
        count = 0
    else:
        count = check_dll(dll, map_file, problems)
    for problem in problems:
        print(f"check-guards: {problem}")
    print(f"check-guards: {pathlib.Path(dll).name}: {count} guarded function(s) with their handler, "
          f"{len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
