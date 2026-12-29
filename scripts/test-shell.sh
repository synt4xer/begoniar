#!/bin/sh
set -eu

TMP_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/begoniar-shell-test.XXXXXX")
trap 'rm -rf "$TMP_ROOT"' EXIT

BOOT_OK="rootfs/overlay/usr/local/bin/begoniar-boot-ok"
DEPLOY="scripts/deploy.sh"

pass() {
    echo "OK: $1"
}

fail() {
    echo "FAIL: $1" >&2
    exit 1
}

# --- Provide sha256sum shim on macOS if absent ---
FAKE_BIN="$TMP_ROOT/bin"
mkdir -p "$FAKE_BIN"
if ! command -v sha256sum >/dev/null 2>&1; then
    cat > "$FAKE_BIN/sha256sum" <<'EOF'
#!/bin/sh
exec shasum -a 256 "$@"
EOF
    chmod +x "$FAKE_BIN/sha256sum"
fi

# Fake ssh executes the remote command locally so we can verify real filesystem state.
cat > "$FAKE_BIN/ssh" <<EOF
#!/bin/sh
shift
if [ -n "\${SSH_LOG:-}" ]; then
    printf '%s\n' "\$*" >> "\$SSH_LOG"
fi
exec sh -c "\$*"
EOF
chmod +x "$FAKE_BIN/ssh"

export PATH="$FAKE_BIN:$PATH"

# --- Test 1: begoniar-boot-ok canonical pending -> healthy ---
STATE1="$TMP_ROOT/state1.json"
cat > "$STATE1" <<'EOF'
{
  "active": "a",
  "healthy": "a",
  "pending": "b",
  "attempts": 2
}
EOF
BEGONIAR_BOOT_STATE_PATH="$STATE1" sh "$BOOT_OK" >/dev/null
grep -q '"active": "b"' "$STATE1" || fail "boot-ok canonical did not promote active=b"
grep -q '"healthy": "b"' "$STATE1" || fail "boot-ok canonical did not promote healthy=b"
grep -q '"pending": null' "$STATE1" || fail "boot-ok canonical did not clear pending"
grep -q '"attempts": 0' "$STATE1" || fail "boot-ok canonical did not reset attempts"
pass "begoniar-boot-ok canonical pending promotion"

# --- Test 2: begoniar-boot-ok compact single-line JSON ---
STATE2="$TMP_ROOT/state2.json"
printf '%s\n' '{"attempts":1,"pending":"a","healthy":"b","active":"b"}' > "$STATE2"
BEGONIAR_BOOT_STATE_PATH="$STATE2" sh "$BOOT_OK" >/dev/null
grep -q '"active": "a"' "$STATE2" || fail "boot-ok compact did not promote active=a"
grep -q '"healthy": "a"' "$STATE2" || fail "boot-ok compact did not promote healthy=a"
pass "begoniar-boot-ok compact JSON parsing"

# --- Test 3: begoniar-boot-ok rejects corrupt / duplicate / unknown JSON ---
for bad in \
    '{}' \
    '{"active":"a","active":"b","healthy":"a","pending":null,"attempts":0}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":0,"extra":1}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":01}' \
    'not-json'
do
    BAD_STATE="$TMP_ROOT/bad.json"
    printf '%s\n' "$bad" > "$BAD_STATE"
    if BEGONIAR_BOOT_STATE_PATH="$BAD_STATE" sh "$BOOT_OK" >/dev/null 2>&1; then
        fail "boot-ok accepted invalid JSON: $bad"
    fi
done
pass "begoniar-boot-ok rejects corrupt/duplicate/unknown JSON"

# --- Test 4: deploy.sh rejects unsafe env vars / host ---
FAKE_SQSH="$TMP_ROOT/slot.sqsh"
printf 'squashfs-test-payload' > "$FAKE_SQSH"
if BEGONIAR_DATA_DIR="/data;rm" sh "$DEPLOY" "root@host" "$FAKE_SQSH" >/dev/null 2>&1; then
    fail "deploy.sh accepted unsafe BEGONIAR_DATA_DIR"
fi
if sh "$DEPLOY" "root@host;id" "$FAKE_SQSH" >/dev/null 2>&1; then
    fail "deploy.sh accepted unsafe HOST"
fi
pass "deploy.sh rejects unsafe host and path inputs"

# --- Test 5: deploy.sh preserves existing healthy slot when staging ---
DATA5="$TMP_ROOT/data5"
mkdir -p "$DATA5"
cat > "$DATA5/boot-state.json" <<'EOF'
{
  "active": "b",
  "healthy": "a",
  "pending": null,
  "attempts": 0
}
EOF
BOOT5="$TMP_ROOT/boot5.img"
REC5="$TMP_ROOT/rec5.img"
printf 'old-boot-content' > "$BOOT5"
printf 'old-rec-content' > "$REC5"

SSH_LOG="$TMP_ROOT/ssh5.log"
export SSH_LOG
BEGONIAR_DATA_DIR="$DATA5" BEGONIAR_BOOT_DEV="$BOOT5" BEGONIAR_RECOVERY_DEV="$REC5" \
    sh "$DEPLOY" "root@fake" "$FAKE_SQSH" "$BOOT5" >/dev/null

[ -f "$DATA5/slot-a.sqsh" ] || fail "deploy.sh did not stage inactive slot-a.sqsh"
grep -q '"active": "b"' "$DATA5/boot-state.json" || fail "deploy.sh did not preserve active=b"
grep -q '"healthy": "a"' "$DATA5/boot-state.json" || fail "deploy.sh overwrote healthy=a"
grep -q '"pending": "a"' "$DATA5/boot-state.json" || fail "deploy.sh did not set pending=a"
# Same boot.img must NOT overwrite recovery!
[ "$(cat "$REC5")" = "old-rec-content" ] || fail "deploy.sh touched recovery when boot.img was unchanged"
pass "deploy.sh preserves healthy slot and skips unchanged boot.img"

# --- Test 6: deploy.sh backs up boot -> recovery BEFORE flashing changed boot.img ---
DATA6="$TMP_ROOT/data6"
mkdir -p "$DATA6"
cat > "$DATA6/boot-state.json" <<'EOF'
{
  "active": "a",
  "healthy": "a",
  "pending": null,
  "attempts": 0
}
EOF
BOOT6="$TMP_ROOT/boot6.img"
REC6="$TMP_ROOT/rec6.img"
NEW_BOOT6="$TMP_ROOT/new_boot6.img"
printf 'original-boot-0000' > "$BOOT6"
printf 'old-recovery-0000' > "$REC6"
printf 'new-boot-image-00' > "$NEW_BOOT6"

BEGONIAR_DATA_DIR="$DATA6" BEGONIAR_BOOT_DEV="$BOOT6" BEGONIAR_RECOVERY_DEV="$REC6" \
    sh "$DEPLOY" "root@fake" "$FAKE_SQSH" "$NEW_BOOT6" >/dev/null

[ "$(cat "$REC6")" = "original-boot-0000" ] || fail "deploy.sh did not back up original boot to recovery"
[ "$(cat "$BOOT6")" = "new-boot-image-00" ] || fail "deploy.sh did not flash new boot.img"
pass "deploy.sh backs up boot to recovery before flashing changed boot.img"

# --- Test 7: deploy.sh rejects boot.img larger than target partition ---
TOO_BIG="$TMP_ROOT/too_big.img"
printf 'this-boot-image-is-way-bigger-than-target' > "$TOO_BIG"
printf 'small' > "$BOOT6"
if BEGONIAR_DATA_DIR="$DATA6" BEGONIAR_BOOT_DEV="$BOOT6" BEGONIAR_RECOVERY_DEV="$REC6" \
    sh "$DEPLOY" "root@fake" "$FAKE_SQSH" "$TOO_BIG" >/dev/null 2>&1; then
    fail "deploy.sh allowed oversized boot.img"
fi
[ "$(cat "$BOOT6")" = "small" ] || fail "deploy.sh modified boot.img despite size failure"
pass "deploy.sh rejects oversized boot.img"

# --- Test 8: begoniar-firewall enforces wlan0 default-deny (IPv4 + IPv6) and trusted-only services ---
FIREWALL="rootfs/overlay/usr/local/bin/begoniar-firewall"
IPT_LOG="$TMP_ROOT/iptables.log"
IP6T_LOG="$TMP_ROOT/ip6tables.log"
cat > "$FAKE_BIN/iptables" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$IPT_LOG"
EOF
cat > "$FAKE_BIN/ip6tables" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$IP6T_LOG"
EOF
chmod +x "$FAKE_BIN/iptables" "$FAKE_BIN/ip6tables"

IPTABLES="$FAKE_BIN/iptables" IP6TABLES="$FAKE_BIN/ip6tables" sh "$FIREWALL"
for pair in "$IPT_LOG:icmp" "$IP6T_LOG:icmpv6"; do
    log="${pair%%:*}"
    icmp_proto="${pair#*:}"
    grep -qx '\-P INPUT DROP' "$log" || fail "firewall ($icmp_proto) did not set INPUT DROP"
    grep -qx '\-P OUTPUT ACCEPT' "$log" || fail "firewall ($icmp_proto) did not keep OUTPUT ACCEPT"
    grep -qx '\-A INPUT -i lo -j ACCEPT' "$log" || fail "firewall ($icmp_proto) did not allow loopback"
    grep -qx '\-A INPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT' "$log" || fail "firewall ($icmp_proto) did not allow established/related"
    for iface in tailscale0 usb0; do
        grep -qx "\-A INPUT -i $iface -p $icmp_proto -j ACCEPT" "$log" || fail "firewall missing $iface $icmp_proto allow"
        grep -qx "\-A INPUT -i $iface -p tcp --dport 22 -j ACCEPT" "$log" || fail "firewall ($icmp_proto) missing $iface:22 allow"
    done
    if grep -q -- '-i wlan0 .*ACCEPT' "$log"; then
        fail "firewall ($icmp_proto) unexpectedly allowed inbound on wlan0"
    fi
    grep -qx '\-A INPUT -i wlan0 -j DROP' "$log" || fail "firewall ($icmp_proto) missing explicit wlan0 DROP"
done
pass "begoniar-firewall enforces wlan0 default-deny (IPv4+IPv6) and trusted-only ports"

# --- Test 9: begoniar-wifi-modules enforces load order and firmware check ---
WIFI_MODS="rootfs/overlay/usr/local/bin/begoniar-wifi-modules"
MOD_LOG="$TMP_ROOT/mod.log"
MOD_DIR="$TMP_ROOT/mods"
FW_DIR="$TMP_ROOT/fw"
STPWMT_FAKE="$TMP_ROOT/stpwmt"
mkdir -p "$MOD_DIR"
touch "$MOD_DIR/wmt_drv.ko" "$MOD_DIR/wmt_chrdev_wifi.ko" "$MOD_DIR/wlan_drv_gen4m.ko"

cat > "$FAKE_BIN/insmod" <<EOF
#!/bin/sh
printf 'insmod %s\n' "\$*" >> "$MOD_LOG"
EOF
chmod +x "$FAKE_BIN/insmod"

if MOD_DIR="$MOD_DIR" FIRMWARE_DIR="$TMP_ROOT/missing-fw" STPWMT_DEV="$STPWMT_FAKE" INSMOD="$FAKE_BIN/insmod" \
    sh "$WIFI_MODS" pre >/dev/null 2>&1; then
    fail "begoniar-wifi-modules pre accepted missing firmware dir"
fi

mkdir -p "$FW_DIR"
touch "$STPWMT_FAKE"
MOD_DIR="$MOD_DIR" FIRMWARE_DIR="$FW_DIR" STPWMT_DEV="$STPWMT_FAKE" INSMOD="$FAKE_BIN/insmod" \
    sh "$WIFI_MODS" pre
rm -f "$STPWMT_FAKE"
MOD_DIR="$MOD_DIR" FIRMWARE_DIR="$FW_DIR" STPWMT_DEV="$STPWMT_FAKE" INSMOD="$FAKE_BIN/insmod" WAIT_SECS=0 \
    sh "$WIFI_MODS" pre >/dev/null 2>&1 || true
MOD_DIR="$MOD_DIR" FIRMWARE_DIR="$FW_DIR" STPWMT_DEV="$STPWMT_FAKE" INSMOD="$FAKE_BIN/insmod" \
    sh "$WIFI_MODS" post

[ "$(sed -n '1p' "$MOD_LOG")" = "insmod $MOD_DIR/wmt_drv.ko" ] || fail "wifi-modules did not load wmt_drv.ko first"
[ "$(sed -n '2p' "$MOD_LOG")" = "insmod $MOD_DIR/wmt_chrdev_wifi.ko" ] || fail "wifi-modules did not load wmt_chrdev_wifi.ko second"
[ "$(sed -n '3p' "$MOD_LOG")" = "insmod $MOD_DIR/wlan_drv_gen4m.ko" ] || fail "wifi-modules did not load wlan_drv_gen4m.ko third"
if sh "$WIFI_MODS" invalid >/dev/null 2>&1; then
    fail "begoniar-wifi-modules accepted invalid phase"
fi
pass "begoniar-wifi-modules enforces firmware check and module load order"

# --- Test 10: begoniar-tailscaled checks /dev/net/tun and sets state dir perms ---
TAILSCALED_WRAP="rootfs/overlay/usr/local/bin/begoniar-tailscaled"
TS_LOG="$TMP_ROOT/ts.log"
TS_STATE="$TMP_ROOT/ts-state"
TS_SOCK="$TMP_ROOT/ts-run/tailscaled.sock"
TS_TUN="$TMP_ROOT/fake-tun"

cat > "$FAKE_BIN/tailscaled" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$TS_LOG"
EOF
chmod +x "$FAKE_BIN/tailscaled"

if TAILSCALED_BIN="$FAKE_BIN/tailscaled" TUN_DEV="$TMP_ROOT/missing-tun" \
    STATE_DIR="$TS_STATE" SOCKET_PATH="$TS_SOCK" sh "$TAILSCALED_WRAP" >/dev/null 2>&1; then
    fail "begoniar-tailscaled accepted missing TUN device"
fi

touch "$TS_TUN"
TAILSCALED_BIN="$FAKE_BIN/tailscaled" TUN_DEV="$TS_TUN" \
    STATE_DIR="$TS_STATE" SOCKET_PATH="$TS_SOCK" sh "$TAILSCALED_WRAP"

grep -qx -- "--state=$TS_STATE/tailscaled.state --socket=$TS_SOCK --tun=tailscale0" "$TS_LOG" \
    || fail "begoniar-tailscaled passed unexpected args: $(cat "$TS_LOG")"
TS_PERM=$(stat -f '%OLp' "$TS_STATE" 2>/dev/null || stat -c '%a' "$TS_STATE")
[ "$TS_PERM" = "700" ] || fail "begoniar-tailscaled state dir perm was $TS_PERM, expected 700"
pass "begoniar-tailscaled validates /dev/net/tun and restricts state dir to 0700"

# --- Test 11: begoniar-zram computes size, configures sysfs, and runs mkswap/swapon ---
ZRAM_BIN="rootfs/overlay/usr/local/bin/begoniar-zram"
ZRAM_SYS="$TMP_ROOT/zram0"
ZRAM_LOG="$TMP_ROOT/zram.log"
ZRAM_MEMINFO="$TMP_ROOT/meminfo"
ZRAM_SWAPS="$TMP_ROOT/swaps"
mkdir -p "$ZRAM_SYS"
echo 0 > "$ZRAM_SYS/disksize"
echo "lzo [lz4]" > "$ZRAM_SYS/comp_algorithm"
printf 'MemTotal:       4194304 kB\n' > "$ZRAM_MEMINFO"
printf 'Filename\tType\tSize\tUsed\tPriority\n' > "$ZRAM_SWAPS"

cat > "$FAKE_BIN/mkswap" <<EOF
#!/bin/sh
printf 'mkswap %s\n' "\$*" >> "$ZRAM_LOG"
EOF
cat > "$FAKE_BIN/swapon" <<EOF
#!/bin/sh
printf 'swapon %s\n' "\$*" >> "$ZRAM_LOG"
EOF
cat > "$FAKE_BIN/swapoff" <<EOF
#!/bin/sh
printf 'swapoff %s\n' "\$*" >> "$ZRAM_LOG"
EOF
chmod +x "$FAKE_BIN/mkswap" "$FAKE_BIN/swapon" "$FAKE_BIN/swapoff"

if ZRAM_SYSFS="$TMP_ROOT/missing-zram" sh "$ZRAM_BIN" start >/dev/null 2>&1; then
    fail "begoniar-zram accepted missing sysfs dir"
fi

BAD_MEMINFO="$TMP_ROOT/bad-meminfo"
printf 'MemTotal:       abc kB\n' > "$BAD_MEMINFO"
if ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" MEMINFO_PATH="$BAD_MEMINFO" SWAPS_PATH="$ZRAM_SWAPS" \
    MKSWAP="$FAKE_BIN/mkswap" SWAPON="$FAKE_BIN/swapon" sh "$ZRAM_BIN" start >/dev/null 2>&1; then
    fail "begoniar-zram accepted non-numeric MemTotal"
fi
if ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" ZRAM_SIZE_BYTES="notanumber" SWAPS_PATH="$ZRAM_SWAPS" \
    MKSWAP="$FAKE_BIN/mkswap" SWAPON="$FAKE_BIN/swapon" sh "$ZRAM_BIN" start >/dev/null 2>&1; then
    fail "begoniar-zram accepted non-numeric ZRAM_SIZE_BYTES"
fi
if ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" MEMINFO_PATH="$ZRAM_MEMINFO" SWAPS_PATH="$ZRAM_SWAPS" \
    ZRAM_ALGO="zstd" MKSWAP="$FAKE_BIN/mkswap" SWAPON="$FAKE_BIN/swapon" sh "$ZRAM_BIN" start >/dev/null 2>&1; then
    fail "begoniar-zram accepted unsupported ZRAM_ALGO"
fi
if ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" MEMINFO_PATH="$ZRAM_MEMINFO" SWAPS_PATH="$ZRAM_SWAPS" \
    ZRAM_ALGO="lz4;id" MKSWAP="$FAKE_BIN/mkswap" SWAPON="$FAKE_BIN/swapon" sh "$ZRAM_BIN" start >/dev/null 2>&1; then
    fail "begoniar-zram accepted unsafe ZRAM_ALGO characters"
fi

ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" MEMINFO_PATH="$ZRAM_MEMINFO" SWAPS_PATH="$ZRAM_SWAPS" \
    MKSWAP="$FAKE_BIN/mkswap" SWAPON="$FAKE_BIN/swapon" SWAPOFF="$FAKE_BIN/swapoff" \
    sh "$ZRAM_BIN" start

[ "$(cat "$ZRAM_SYS/disksize")" = "2147483648" ] || fail "begoniar-zram disksize mismatch: $(cat "$ZRAM_SYS/disksize")"
[ "$(cat "$ZRAM_SYS/comp_algorithm")" = "lz4" ] || fail "begoniar-zram comp_algorithm mismatch"
[ "$(sed -n '1p' "$ZRAM_LOG")" = "mkswap /dev/zram0" ] || fail "begoniar-zram did not call mkswap"
[ "$(sed -n '2p' "$ZRAM_LOG")" = "swapon -p 100 /dev/zram0" ] || fail "begoniar-zram did not call swapon -p 100"

printf '/dev/zram0 partition 2097148 0 100\n' >> "$ZRAM_SWAPS"
ZRAM_DEV="/dev/zram0" ZRAM_SYSFS="$ZRAM_SYS" SWAPS_PATH="$ZRAM_SWAPS" \
    SWAPOFF="$FAKE_BIN/swapoff" sh "$ZRAM_BIN" stop
[ "$(sed -n '3p' "$ZRAM_LOG")" = "swapoff /dev/zram0" ] || fail "begoniar-zram stop did not call swapoff"
if sh "$ZRAM_BIN" bogus >/dev/null 2>&1; then
    fail "begoniar-zram accepted invalid action"
fi
pass "begoniar-zram configures 50% RAM size, algo, swapon/swapoff"

echo "ALL SHELL TESTS PASSED"
