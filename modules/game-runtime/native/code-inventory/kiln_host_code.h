#pragma once
// Kiln layer (MIT): the host's own changes to the game's code (abi/runtime_host.h: code_changes_generation and
// code_changes; Kiln 0.2.0-dev.32.19). Windows-independent: the caller supplies the readers
// (resolve_original_call_graph.cpp; kiln/native/tests/host_code_test.cpp).
//
// Kiln changes the game's code for its mods: kiln.hooks' detours, mid hooks and patches, and kiln-content's stack and
// level guards. ShroudForge's original-code reader compares the loaded code with the exe file and refuses what differs:
// the whole file (then every function is read live, and a function whose entry jumps out of the image cannot be read),
// or a function holding a mid hook. So while Kiln changed code on the walk of a spawn contract, runtime.world.entity.spawn
// stayed "not ready" (Pawz, Kiln 32.17: Kiln Auto Loot's stack guard, kiln-gameplay's mid hooks on PlaceProp).
//
// With the host's list, the reader reads a range Kiln changed as the file's bytes, when all of these hold:
//  - the file reader answers for the whole range (it lies in the file's executable sections);
//  - Kiln's original bytes there are the file's bytes (a Kiln change over another module's patch is not Kiln's alone);
//  - the whole range holds exactly Kiln's installed bytes now (another module's write over Kiln's is not Kiln's).
// A range that holds the file's bytes needs nothing; every other byte is read as it is, so another module's patch is
// judged exactly as before.
//
// Freshness without a lock on the hot path: Kiln records a change (and moves the generation) before it writes it, drops
// the record (moving it again) before it writes the old bytes back, and the list is fetched under the lock Kiln's
// writers hold. Read() takes the list it has, copies the live bytes, and only
// then asks the generation: unchanged, so every byte it copied belongs to a state that list covers. Moved, so it fetches
// the list again (waiting for a writer that is busy) and copies again, so a write half done during the first copy is
// read whole.
#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <span>
#include <vector>

#include "abi/runtime_api.h"

namespace KilnHostCode {
using GenerationFunction = std::uint64_t(KFC_RUNTIME_CALL*)(void);
using ListFunction = std::size_t(KFC_RUNTIME_CALL*)(std::uint8_t* out, std::size_t capacity, std::uint64_t* generation);

struct Change {
    std::uint32_t rva{}, size{};
    std::vector<std::uint8_t> original, installed;
};
using Changes = std::vector<Change>;

// The host's list (abi/runtime_host.h): records of `uint32 rva, uint32 size, original[size], installed[size]`,
// little-endian, sorted by rva, not overlapping, each at least one byte and inside the image. Anything else: false and an
// empty `out` (none of it is used).
inline bool parse(std::span<const std::uint8_t> bytes, std::uint32_t image_size, Changes& out) {
    out.clear();
    const auto u32 = [&](std::size_t at) {
        return static_cast<std::uint32_t>(bytes[at]) | static_cast<std::uint32_t>(bytes[at + 1]) << 8 |
            static_cast<std::uint32_t>(bytes[at + 2]) << 16 | static_cast<std::uint32_t>(bytes[at + 3]) << 24;
    };
    std::uint64_t previous_end{};
    for (std::size_t at{}; at < bytes.size();) {
        if (bytes.size() - at < 8) { out.clear(); return false; }
        const auto rva = u32(at), size = u32(at + 4);
        at += 8;
        if (!size || size > (bytes.size() - at) / 2 || rva < previous_end || rva > image_size || size > image_size - rva) {
            out.clear();
            return false;
        }
        Change change{rva, size, {bytes.begin() + at, bytes.begin() + at + size},
            {bytes.begin() + at + size, bytes.begin() + at + 2 * static_cast<std::size_t>(size)}};
        at += 2 * static_cast<std::size_t>(size);
        previous_end = std::uint64_t{rva} + size;
        out.push_back(std::move(change));
    }
    return true;
}

// The first change that ends past `rva` (the list is sorted and does not overlap, so ends are sorted too).
inline Changes::const_iterator first_over(const Changes& changes, std::uint32_t rva) {
    return std::partition_point(changes.begin(), changes.end(),
        [rva](const Change& change) { return std::uint64_t{change.rva} + change.size <= rva; });
}

// `out` holds `size` bytes read live at `rva`. Every change over them whose original bytes the file confirms and that
// holds its installed bytes, all of them, is put back to the file's bytes in `out`. live(rva, out, n) reads live bytes
// (the part of a change outside the window); file(rva, out, n) reads the file's (false outside its executable sections).
// Returns how many changes were put back.
template<class Live, class File>
std::size_t restore(const Changes& changes, std::uint32_t rva, std::uint8_t* out, std::size_t size, Live&& live, File&& file) {
    std::size_t restored{};
    if (!out || !size) return 0;
    const std::uint64_t end = std::uint64_t{rva} + size;
    std::vector<std::uint8_t> scratch;
    for (auto it = first_over(changes, rva); it != changes.end() && it->rva < end; ++it) {
        const Change& change = *it;
        const std::uint64_t change_end = std::uint64_t{change.rva} + change.size;
        const std::uint64_t low = (std::max)(std::uint64_t{change.rva}, std::uint64_t{rva});
        const std::uint64_t high = (std::min)(change_end, end);
        auto* window = out + (low - rva);
        const auto offset = static_cast<std::size_t>(low - change.rva), count = static_cast<std::size_t>(high - low);
        // the host's bytes are not there now (the file's, or another module's): read as they are
        if (std::memcmp(window, change.installed.data() + offset, count)) continue;
        scratch.resize(change.size);
        if (!file(change.rva, scratch.data(), change.size) ||
            std::memcmp(scratch.data(), change.original.data(), change.size)) continue;
        if (low != change.rva || high != change_end) {
            if (!live(change.rva, scratch.data(), change.size) ||
                std::memcmp(scratch.data(), change.installed.data(), change.size)) continue;
        }
        std::memcpy(window, change.original.data() + offset, count);
        ++restored;
    }
    return restored;
}

class Source {
    std::atomic<GenerationFunction> generation_function{nullptr};
    std::atomic<ListFunction> list_function{nullptr};
    std::mutex mutex;
    std::shared_ptr<const Changes> cached;  // under mutex, like the three below
    std::uint64_t cached_generation{};
    std::uint32_t cached_image_size{};
    bool fetched{};

    // mutex held: the whole list from the host, through its writers' lock
    void fetch_locked(ListFunction list, std::uint32_t image_size) {
        std::vector<std::uint8_t> bytes;
        std::uint64_t generation{};
        for (;;) {  // its size, then the list; again when it grew in between
            const auto need = list(bytes.empty() ? nullptr : bytes.data(), bytes.size(), &generation);
            if (need <= bytes.size()) { bytes.resize(need); break; }
            bytes.resize(need);
        }
        auto changes = std::make_shared<Changes>();
        parse(bytes, image_size, *changes);  // malformed: none of it
        cached = std::move(changes);
        cached_generation = generation;
        cached_image_size = image_size;
        fetched = true;
    }
    // The list this source has (fetched on first use, or when it was fetched for another image size), and its generation.
    std::shared_ptr<const Changes> held(std::uint32_t image_size, std::uint64_t& generation) {
        const auto list = list_function.load(std::memory_order_acquire);
        if (!list) return nullptr;
        std::lock_guard lock(mutex);
        if (!fetched || cached_image_size != image_size) fetch_locked(list, image_size);
        generation = cached_generation;
        return cached;
    }
    // Fetched again, unless another thread already fetched one past `seen`.
    void refresh(std::uint32_t image_size, std::uint64_t seen) {
        const auto list = list_function.load(std::memory_order_acquire);
        if (!list) return;
        std::lock_guard lock(mutex);
        if (!fetched || cached_image_size != image_size || cached_generation == seen) fetch_locked(list, image_size);
    }

public:
    // Both functions or none (abi/runtime_host.h); none takes the host's list away.
    void Offer(GenerationFunction generation, ListFunction list) {
        if (!generation || !list) generation = nullptr, list = nullptr;
        std::lock_guard lock(mutex);
        generation_function.store(generation, std::memory_order_release);
        list_function.store(list, std::memory_order_release);
        cached.reset();
        cached_generation = 0;
        fetched = false;
    }
    bool Offered() const { return list_function.load(std::memory_order_acquire) != nullptr; }

    // `size` bytes at `rva` as the original-code reader sees them: live, with the host's changes read as the file's
    // (restore() above). False only when `live` fails. Without a host: exactly live().
    template<class Live, class File>
    bool Read(std::uint32_t image_size, std::uint32_t rva, std::uint8_t* out, std::size_t size, Live&& live, File&& file) {
        if (!Offered()) return live(rva, out, size);
        for (unsigned round{};; ++round) {
            std::uint64_t used{};
            const auto changes = held(image_size, used);
            const auto ask = generation_function.load(std::memory_order_acquire);
            if (!changes || !ask) return live(rva, out, size);  // the host went meanwhile
            if (!live(rva, out, size)) return false;
            restore(*changes, rva, out, size, live, file);
            // After every read above: unchanged, so the list covers each byte they saw (see the top of this file). A host
            // whose generation never settles (it writes code all the time, or its two functions disagree) gets plain live
            // bytes after the 16th read: judged exactly as without a host.
            if (ask() == used) return true;
            if (round == 15) return live(rva, out, size);
            refresh(image_size, used);
        }
    }

    // For the log: how many changes the host lists now, and how many of them are read as the file's bytes.
    template<class Live, class File>
    void Count(std::uint32_t image_size, std::size_t& listed, std::size_t& restored, Live&& live, File&& file) {
        listed = restored = 0;
        std::uint64_t used{};
        const auto changes = held(image_size, used);
        if (!changes) return;
        listed = changes->size();
        std::vector<std::uint8_t> bytes;
        for (const auto& change : *changes) {
            bytes.resize(change.size);
            if (live(change.rva, bytes.data(), bytes.size()) && std::memcmp(bytes.data(), change.original.data(), bytes.size()))
                restored += restore(*changes, change.rva, bytes.data(), bytes.size(), live, file);
        }
    }
};
inline Source& source() {
    static Source value;
    return value;
}
}  // namespace KilnHostCode
