#!/usr/bin/env bash
# Inventory a Rust crate or workspace before an architecture review.
#
# Prints facts only, no judgements: manifests, layout, modules, public surface,
# dependencies, unsafe, concurrency primitives, panic surface, lint
# suppressions and tests. The reviewer decides what the facts mean.
#
# Usage: scan.sh [ROOT]          ROOT defaults to the current directory.
# Env:   SCAN_MAX_LINES=N        cap on lines per listing (default 40).
#
# Read-only: never builds, never writes Cargo.lock, never touches the network.
# Counts come from text search, so they include test code, comments and
# strings. Treat them as pointers to look at, not as exact measurements.

set -uo pipefail

ROOT="${1:-.}"
cd "$ROOT" 2>/dev/null || { echo "scan.sh: cannot cd to '$ROOT'" >&2; exit 2; }
[ -f Cargo.toml ] || { echo "scan.sh: no Cargo.toml in $(pwd)" >&2; exit 2; }

# 40 lines per listing keeps the whole report readable in one screen-ful per
# section; large crates can raise it.
MAX="${SCAN_MAX_LINES:-40}"

if command -v rg >/dev/null 2>&1; then
  search() { rg --no-heading -n -g '*.rs' -g '!target/**' -e "$1" . 2>/dev/null; }
  count()  { rg -c -g '*.rs' -g '!target/**' -e "$1" . 2>/dev/null | sort -t: -k2 -rn; }
else
  search() { grep -rnE --include='*.rs' --exclude-dir=target --exclude-dir=.git -e "$1" . 2>/dev/null; }
  count()  { grep -rcE --include='*.rs' --exclude-dir=target --exclude-dir=.git -e "$1" . 2>/dev/null \
               | grep -v ':0$' | sort -t: -k2 -rn; }
fi

cap()     { awk -v max="$MAX" 'NR<=max {print} END {if (NR>max) printf "  ... %d more (raise SCAN_MAX_LINES to see all)\n", NR-max}'; }
total()   { search "$1" | wc -l | tr -d ' '; }
section() { printf '\n## %s\n' "$1"; }
or_none() { local out; out="$(cat)"; if [ -n "$out" ]; then printf '%s\n' "$out"; else echo "  (none)"; fi; }

echo "# Rust architecture scan: $(pwd)"
command -v rustc >/dev/null 2>&1 && echo "toolchain: $(rustc --version 2>/dev/null)"

# ---------------------------------------------------------------------------
section "Manifests and tooling config"
find . -name Cargo.toml -not -path '*/target/*' -not -path './.git/*' | sort | while read -r f; do
  echo "- $f"
  sed -n '/^\[package\]/,/^\[/p' "$f" | grep -E '^[[:space:]]*(name|edition|rust-version)[[:space:]]*=' | sed 's/^/    /'
  grep -qE '^\[workspace\]' "$f" && echo "    [workspace] present"
  if grep -qE '^\[(workspace\.)?lints' "$f" || grep -qE '^lints\.workspace[[:space:]]*=[[:space:]]*true' "$f"; then
    echo "    [lints] configured"
  else
    echo "    no [lints] table"
  fi
  feats="$(sed -n '/^\[features\]/,/^\[/p' "$f" | grep -E '^[A-Za-z0-9_-]+[[:space:]]*=' | cut -d= -f1 | tr -d ' ' | tr '\n' ' ')"
  [ -n "$feats" ] && echo "    features: $feats"
done
for cfg in clippy.toml .clippy.toml rustfmt.toml .rustfmt.toml rust-toolchain.toml rust-toolchain deny.toml .config/nextest.toml; do
  [ -f "$cfg" ] && echo "- $cfg present"
done

# ---------------------------------------------------------------------------
section "Source files by size (lines)"
find . -name '*.rs' -not -path '*/target/*' -not -path './.git/*' -exec wc -l {} + 2>/dev/null \
  | grep -v ' total$' | sort -rn | cap | or_none

section "Module declarations"
search '^[[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?mod[[:space:]]+[A-Za-z_][A-Za-z0-9_]*[[:space:]]*[;{]' | cap | or_none

section "Public items per file (plain pub; pub(crate)/pub(super) excluded)"
count '^[[:space:]]*pub[[:space:]]+(unsafe[[:space:]]+)?(async[[:space:]]+)?(const[[:space:]]+)?(fn|struct|enum|trait|type|const|static|mod|use|union)[[:space:]]' \
  | cap | or_none

# ---------------------------------------------------------------------------
section "Direct dependencies"
# --locked --offline: fail rather than resolve, write Cargo.lock or hit the network.
if command -v cargo >/dev/null 2>&1 && tree_out="$(cargo tree --workspace --depth 1 --edges normal,build,dev --locked --offline 2>/dev/null)"; then
  printf '%s\n' "$tree_out" | cap
else
  echo "  (cargo tree unavailable offline; dependency tables from manifests instead)"
  find . -name Cargo.toml -not -path '*/target/*' | while read -r f; do
    sed -n '/^\[\(.*\)dependencies\]/,/^\[/p' "$f" | grep -vE '^[[:space:]]*(#|$)' | sed "s|^|  $f: |"
  done | cap | or_none
fi

# ---------------------------------------------------------------------------
section "Unsafe"
lint_cfg="$(grep -rhoE 'unsafe_code[[:space:]]*=[[:space:]]*"?[a-z]+' --include=Cargo.toml . 2>/dev/null | head -1)"
echo "crate attrs forbidding/denying unsafe_code: $(total '#!\[(forbid|deny)\(unsafe_code')"
echo "unsafe_code in [lints]: ${lint_cfg:-not set}"
echo "unsafe blocks/fns/impls/attrs: $(total '(^|[^A-Za-z0-9_])unsafe[[:space:]]*(\{|fn|impl|extern|trait|\()')"
echo "// SAFETY: comments: $(total '//[[:space:]]*SAFETY:')"
echo "high-risk sites:"
search 'unsafe[[:space:]]+impl[[:space:]]+(Send|Sync)|static[[:space:]]+mut[[:space:]]|transmute|from_raw_parts|get_unchecked|MaybeUninit|UnsafeCell|ManuallyDrop' \
  | cap | or_none

# ---------------------------------------------------------------------------
section "Concurrency primitives (occurrence counts)"
while IFS='|' read -r label pattern; do
  [ -z "$label" ] && continue
  printf '  %-40s %s\n' "$label" "$(total "$pattern")"
done <<'EOF'
OS threads (thread::spawn / Builder)|thread::spawn|thread::Builder
scoped threads (thread::scope)|thread::scope
rayon data parallelism|par_iter|par_chunks|into_par_iter|par_bridge|rayon::
Arc|Arc<|Arc::new|Arc::clone
Mutex|Mutex<|Mutex::new
RwLock|RwLock<|RwLock::new
Condvar / Barrier|Condvar|Barrier
atomic types|Atomic(Bool|U8|U16|U32|U64|Usize|I8|I16|I32|I64|Isize|Ptr)
Ordering::Relaxed|Relaxed
Acquire/Release/AcqRel/SeqCst|(Acquire|Release|AcqRel|SeqCst)
channels|mpsc::|sync_channel|crossbeam_channel|crossbeam::channel|flume::|async_channel
lock-free queues / swaps|rtrb|ringbuf|ArrayQueue|SegQueue|ArcSwap|arc_swap
async fn / .await|async fn|async move|\.await
async runtimes|tokio::|async_std::|smol::|futures::executor
blocking calls (check async context)|block_on|spawn_blocking|thread::sleep|recv\(\)
Rc / RefCell / Cell (not thread-safe)|Rc<|Rc::new|RefCell<|Cell<
globals (static / thread_local / lazy)|^[[:space:]]*(pub[^ ]*[[:space:]]+)?static[[:space:]]|thread_local!|OnceLock|LazyLock|lazy_static!|once_cell
poisoning handled explicitly|PoisonError|into_inner\(\)|is_poisoned|clear_poison
EOF

echo "lock acquisition sites:"
search '\.(lock|try_lock)\(\)|\.(read|write)\(\)\.(unwrap|expect)' | cap | or_none

# ---------------------------------------------------------------------------
section "Panic surface per file (unwrap/expect/panic!/unreachable!/todo!/unimplemented!; includes test code)"
count '\.unwrap\(\)|\.expect\(|panic!|unreachable!|todo!|unimplemented!' | cap | or_none

section "Lint suppressions"
search '#!?\[(allow|expect)\(' | cap | or_none

section "Debug output and markers (println!/eprintln!/dbg!/TODO/FIXME)"
search '(^|[^A-Za-z_])(println!|eprintln!|print!|eprint!|dbg!)|TODO|FIXME|XXX|HACK' | cap | or_none

# ---------------------------------------------------------------------------
section "Tests"
echo "  #[test] functions:                $(total '#\[test\]')"
echo "  async tests (#[tokio::test] ...): $(total '#\[(tokio|async_std)::test')"
echo "  #[cfg(test)] modules:             $(total '#\[cfg\(test\)\]')"
echo "  property tests:                   $(total 'proptest!|#\[proptest\]|quickcheck')"
echo "  snapshot asserts (insta):         $(total 'assert_(debug_|yaml_|json_|ron_)?snapshot!')"
echo "  loom / shuttle models:            $(total 'loom::model|shuttle::check')"
echo "  doc-comment code fences (~2/ex):  $(total '^[[:space:]]*//[/!][[:space:]]*```')"
echo "  integration test files (tests/):  $(find . -path '*/target' -prune -o -path '*/tests/*.rs' -print | wc -l | tr -d ' ')"
echo "  bench files (benches/):           $(find . -path '*/target' -prune -o -path '*/benches/*.rs' -print | wc -l | tr -d ' ')"
echo "  fuzz targets (fuzz/):             $(find . -path '*/target' -prune -o -path '*/fuzz/*.rs' -print | wc -l | tr -d ' ')"
