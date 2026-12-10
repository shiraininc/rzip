#!/bin/bash
# Comprehensive test suite for the Rust rzip rewrite (cross-checks against
# the original Python implementation).
set -u
HERE=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
RZIP="${RZIP:-$HERE/../target/release/rzip}"
PYRZIP="${PYRZIP:-$HERE/../reference/rzip.py}"
# The suite changes directory while running; force absolute paths.
case "${RZIP}" in   /*) ;; *) RZIP="$PWD/${RZIP}" ;; esac
case "${PYRZIP}" in /*) ;; *) PYRZIP="$PWD/${PYRZIP}" ;; esac
T=$(mktemp -d /tmp/rztest-suite.XXXXXX)
PASS=0; FAIL=0

ok()   { PASS=$((PASS+1)); echo "  PASS: $1"; }
bad()  { FAIL=$((FAIL+1)); echo "  FAIL: $1"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/dev/null 2>&1; then ok "$desc"; else bad "$desc"; fi
}
check_fail() { # expect nonzero exit
    local desc="$1"; shift
    if "$@" >/dev/null 2>&1; then bad "$desc (expected failure)"; else ok "$desc"; fi
}
expect_code() { # expect_code <code> <desc> <cmd...>
    local want="$1" desc="$2"; shift 2
    "$@" >/dev/null 2>&1
    local got=$?
    if [ "$got" = "$want" ]; then ok "$desc (exit $got)"; else bad "$desc (exit $got, want $want)"; fi
}
sha() { sha256sum "$1" | cut -d' ' -f1; }

echo "== setup fixtures =="
mkdir -p $T/data/sub $T/data2 $T/mix/d1 $T/mix/d2
head -c 2097152 /dev/urandom > $T/data/a.bin                          # 2 MiB random
cat $T/data/a.bin > $T/data/b.bin; head -c 1048576 /dev/urandom >> $T/data/b.bin  # shares chunk0 with a.bin
printf 'line one\nline two\nshared text\n' > $T/data/sub/c.txt
head -c 2621440 /dev/urandom > $T/data/odd.bin                        # 2.5 MiB, non-multiple of 1 MiB
echo dup > $T/data2/c.txt                                             # same basename in second dir
head -c 1048576 /dev/urandom > $T/data2/d.bin
echo f1 > $T/mix/d1/file.txt; echo f2 > $T/mix/d2/file.txt            # collision case
truncate -s 0 $T/empty.dat
printf 'only small text\n' > $T/small.txt

echo "== T1 basic roundtrip + aliases =="
check "compress dir (compress)"      $RZIP compress $T/data -o $T/t1.rz
check "verify (t alias)"             $RZIP t $T/t1.rz
check "extract (x alias)"            $RZIP x $T/t1.rz -d $T/t1out
check "tree identical"               diff -r $T/data $T/t1out/data
check "info (i alias)"               $RZIP i $T/t1.rz
expect_code 0 "verify exit code"     $RZIP verify $T/t1.rz

echo "== T2 cross-file dedup =="
$RZIP c $T/data/a.bin $T/data/b.bin -o $T/t2.rz >/dev/null 2>&1
check "compress 2 files"             $RZIP c $T/data/a.bin $T/data/b.bin -o $T/t2.rz
$RZIP info $T/t2.rz | grep -q "unique," && ok "info runs"
U=$($RZIP info $T/t2.rz | grep -oP '\d+ chunks referenced, \K\d+')
if [ "$U" = "3" ]; then ok "shared chunk counted once (unique=3)"; else bad "dedup index wrong (unique=$U, want 3)"; fi
check "extract 2 files"              $RZIP x $T/t2.rz -d $T/t2out
check "a.bin identical"              cmp -s $T/data/a.bin $T/t2out/a.bin
check "b.bin identical"              cmp -s $T/data/b.bin $T/t2out/b.bin

echo "== T3 default output names =="
cd $T && $RZIP c data/a.bin >/dev/null 2>&1 && [ -f $T/data/a.bin.rz ] && ok "single file -> <dir-of-input>/<name>.rz" || bad "single file default name"
$RZIP c data2 data/sub/c.txt >/dev/null 2>&1 && [ -f $T/archive.rz ] && ok "multi input -> archive.rz" || bad "multi input default name"
cd /; rm -f $T/data/a.bin.rz $T/archive.rz

echo "== T4 collisions and traversal naming =="
check "mix dirs with same basename"  $RZIP c $T/mix/d1 $T/mix/d2 -o $T/t4.rz
$RZIP info $T/t4.rz | grep -q "d1/file.txt" && $RZIP info $T/t4.rz | grep -q "d2/file.txt" && ok "rel paths keep dir prefixes" || bad "names lost"
check "mix file + dir + explicit file" $RZIP c $T/data/a.bin $T/data/sub $T/small.txt -o $T/t4b.rz
check "mixed extract"                $RZIP x $T/t4b.rz -d $T/t4bout
check "mixed tree identical"         diff -r <(cd $T/data/sub && find . -type f | sort | xargs -I{} sha256sum {}) <(cd $T/t4bout/sub && find . -type f | sort | xargs -I{} sha256sum {})

echo "== T5 empty + tiny archives =="
check "compress empty file"          $RZIP c $T/empty.dat -o $T/t5.rz
check "rust verify empty archive"    $RZIP t $T/t5.rz
# NOTE: the Python original cannot verify/extract archives with zero unique
# chunks (its decompressor never reaches the xz end marker -> eof stays
# False). The Rust rewrite fixes this corner case; documented, not a bug.
check_fail "python verify empty (upstream limitation)" python3 $PYRZIP t $T/t5.rz
check "rust extract empty archive"   $RZIP x $T/t5.rz -d $T/t5out
check "empty extracted"              cmp -s $T/empty.dat $T/t5out/empty.dat
check "compress tiny file"           $RZIP c $T/small.txt -o $T/t5b.rz
check "python extract tiny"          python3 $PYRZIP extract $T/t5b.rz -d $T/t5bout
check "tiny identical"               cmp -s $T/small.txt $T/t5bout/small.txt

echo "== T6 flag variations =="
check "--fast mode"                  $RZIP c $T/data -o $T/t6a.rz --fast
check "rust verify fast archive"     $RZIP t $T/t6a.rz
check "python verify fast archive"   python3 $PYRZIP t $T/t6a.rz
check "--chunk-mib 2"                $RZIP c $T/data -o $T/t6b.rz --chunk-mib 2
check "python verify chunk2"         python3 $PYRZIP t $T/t6b.rz
check "--dict-mib 16"                $RZIP c $T/data/sub -o $T/t6c.rz --dict-mib 16
check "python verify dict16"         python3 $PYRZIP t $T/t6c.rz
check "--chunk-mib=8 equals form"    $RZIP c $T/data/sub/c.txt -o $T/t6d.rz --chunk-mib=8
check "-o attached form"             $RZIP c $T/small.txt -o$T/t6e.rz && [ -f $T/t6e.rz ]
check "--output equals form"         $RZIP c $T/small.txt --output=$T/t6f.rz && [ -f $T/t6f.rz ]
check "-d attached form"             $RZIP x $T/t6e.rz -d$T/t6eout && [ -f $T/t6eout/small.txt ]

echo "== T7 corruption handling =="
cp $T/t1.rz $T/trunc.rz && truncate -s 1000 $T/trunc.rz
check_fail "truncated archive verify fails"   $RZIP t $T/trunc.rz
cp $T/t1.rz $T/flip.rz && python3 -c "
f=open('$T/flip.rz','r+b'); f.seek(2000); b=f.read(1); f.seek(2000); f.write(bytes([b[0]^0xff])); f.close()"
check_fail "flipped payload byte fails"       $RZIP t $T/flip.rz
cp $T/t1.rz $T/crc.rz && python3 -c "
f=open('$T/crc.rz','r+b'); b=bytearray(f.read(64)); b[10]^=0xff; f.seek(0); f.write(b); f.close()"
check_fail "corrupt xz header fails"          $RZIP t $T/crc.rz
printf 'garbage-not-rzip!!' > $T/badmagic.rz
check_fail "bad magic rejected"               $RZIP t $T/badmagic.rz
head -c 5 $T/t1.rz > $T/tiny.rz
check_fail "too small rejected"               $RZIP i $T/tiny.rz
expect_code 1 "truncated archive exits 1 (parity with python)" $RZIP t $T/trunc.rz
# craft an archive whose payload decodes fine but whose recorded sha is wrong
T=$T python3 - <<'PYEOF'
import os, struct, json
p = os.environ['T'] + '/t1.rz'
d = open(p,'rb').read()
meta_len = struct.unpack('<I', d[5:9])[0]
meta = json.loads(d[-meta_len:])
meta['entries'][0]['sha'] = '0'*64
mb = json.dumps(meta, separators=(',',':')).encode()
with open(os.environ['T'] + '/shabad.rz', 'wb') as f:
    f.write(d[:-meta_len] + mb)
    f.seek(5)
    f.write(struct.pack('<I', len(mb)))
PYEOF
expect_code 2 "sha mismatch exits 2 (rust)"  $RZIP t $T/shabad.rz
expect_code 2 "sha mismatch exits 2 (python)" python3 $PYRZIP t $T/shabad.rz
check_fail "missing archive errors"           $RZIP t $T/does-not-exist.rz

echo "== T8 CLI errors (argparse parity) =="
expect_code 2 "invalid int value"          $RZIP c $T/small.txt --chunk-mib abc
expect_code 2 "missing subcommand"         $RZIP
expect_code 2 "missing inputs"             $RZIP c
expect_code 2 "missing archive"            $RZIP x
expect_code 2 "unknown flag"               $RZIP c $T/small.txt --bogus
expect_code 2 "invalid choice"             $RZIP frobnicate
expect_code 2 "unknown global flag"        $RZIP --bogus info
check  "help exits 0"                      $RZIP --help
check  "compress help exits 0"             $RZIP c --help
$RZIP --version | grep -q "rzip 1.0" && ok "version string" || bad "version string"

echo "== T9 input protection =="
check_fail "output overwrites input"       $RZIP c $T/small.txt -o $T/small.txt
check_fail "nonexistent input"             $RZIP c $T/ghost.bin
check_fail "chunk-mib 0 rejected"          $RZIP c $T/small.txt --chunk-mib 0

echo "== T10 multi-input python interop =="
check "rust multi-input archive"           $RZIP c $T/data/a.bin $T/data/sub $T/data2 -o $T/t10.rz
check "python verifies rust multi"         python3 $PYRZIP t $T/t10.rz
check "python extracts rust multi"         python3 $PYRZIP x $T/t10.rz -d $T/t10py
check "python-made multi archive"          python3 $PYRZIP c $T/data/a.bin $T/data/sub $T/data2 -o $T/t10py.rz
check "rust verifies python multi"         $RZIP t $T/t10py.rz
check "rust extracts python multi"         $RZIP x $T/t10py.rz -d $T/t10rs
check "a.bin identical both ways"          cmp -s $T/t10py/a.bin $T/t10rs/a.bin

echo "== T11 dedup on repetitive big file =="
mkdir -p $T/big && python3 -c "
import os
blk = os.urandom(1048576)
with open('$T/big/logs.txt','wb') as f:
    for i in range(64): f.write(blk)
"   # 64 MiB, all same chunk
$RZIP c $T/big -o $T/t11.rz >/dev/null 2>&1
S=$(stat -c %s $T/t11.rz)
if [ "$S" -lt 1200000 ]; then ok "repetitive 64 MiB -> ${S} B (huge ratio)"; else bad "ratio poor: $S bytes"; fi
check "python verifies repetitive"         python3 $PYRZIP t $T/t11.rz

echo
echo "==================== RESULTS: $PASS passed, $FAIL failed ===================="
[ $FAIL -eq 0 ] || exit 1
