# Release notes to paste by hand (OPEN_ITEMS #90)

The office network blocks release edits, so do this from home Wi-Fi or a phone,
logged in to the personal GitHub account (arunkatherashala).

## How

1. Open the release page (links below).
2. Click the pencil icon (Edit release).
3. Put the cursor at the very TOP of the notes box and paste the text for that release.
   Keep all the old text below it. Do not delete anything.
4. Leave "Set as a pre-release" ticked.
5. Click "Update release".
6. Tell Claude when done; it checks the pages with a read-only request.

---

## 1. v1.0.0-rc.1

Page: https://github.com/arunkatherashala/Killer/releases/tag/v1.0.0-rc.1

Paste this at the top (copy from the next line to the line before "---"):

> **Known issue:** `killer_super --version` reports 4.0.0 instead of 1.0.0. The `killer` binary reports the correct version. Fixed in [v1.0.0-rc.2](https://github.com/arunkatherashala/Killer/releases/tag/v1.0.0-rc.2).


---

## 2. v1.0.0-rc.2

Page: https://github.com/arunkatherashala/Killer/releases/tag/v1.0.0-rc.2

Paste this at the top (everything between the two START/END lines, not those lines):

=== START ===
# What is new in v1.0.0-rc.2

* **Fix:** `killer_super --version` reports the crate version (1.0.0). rc.1 shipped it printing a stale 4.0.0. The release smoke test now checks both binaries.
* **Speed work, measured in CPU cycles** (full tables in `SOURCE/src/v2-rust/killer/bench/RESULTS.md`, section "Final measurement after Phase 2-3"):
  * Faster object, dict and closure code, SIMD vector builtins, `parallel_map`, an AI content cache for embeddings, and automatic bounded memoization of pure tree-recursive functions (`@memo` / `@nomemo`, `KILLER_MEMO=0` to turn it off).
  * Against CPython 3.12 on 24 benchmark pairs, grouped by measured noise: 10 faster, 11 about equal, 3 slower (closures 1.29x, nested_data 1.49x, obj_methods 1.63x Python's cycles). The geometric mean of Killer/Python cycles is 0.66, or 0.85 without the two algorithmic outliers (str_concat, memo_recursion).
  * Memoization matches Python's `functools.lru_cache`; it does not beat it.
* **Checked for this release:** all four archives were built by the tag run. The `--version` smoke test ran on linux-x64, macos-arm64 and windows-x64. The Windows archive was also downloaded and checked by hand: checksum, both `--version` outputs, a sample program.
* **Not checked:** the macos-x64 archive is cross-built on an ARM runner and was not run. The "Not tested" list below is from rc.1. Since then a real tag run of the release workflow has passed (rc.1 and rc.2); the other items still apply.

---

=== END ===
