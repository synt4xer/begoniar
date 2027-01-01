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

# --- Test 3: begoniar-boot-ok rejects corrupt / duplicate / unknown / out-of-range JSON ---
for bad in \
    '{}' \
    '{"active":"a","active":"b","healthy":"a","pending":null,"attempts":0}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":0,"extra":1}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":01}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":256}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":999}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":999999999999999999999}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":-1}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":"0"}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":0,}' \
    '{"active":"a","healthy":"c","pending":null,"attempts":0}' \
    '{"active":"a","healthy":"a","pending":"x","attempts":0}' \
    '{"active":"a","healthy":"a","pending":null}' \
    '{"active" "a","healthy":"a","pending":null,"attempts":0}' \
    '{"active":"a","healthy":"a","pending":null,"attempts":0' \
    'not-json'
do
    BAD_STATE="$TMP_ROOT/bad.json"
    printf '%s\n' "$bad" > "$BAD_STATE"
    orig=$(cat "$BAD_STATE")
    if BEGONIAR_BOOT_STATE_PATH="$BAD_STATE" sh "$BOOT_OK" >/dev/null 2>&1; then
        fail "boot-ok accepted invalid JSON: $bad"
    fi
    [ "$(cat "$BAD_STATE")" = "$orig" ] || fail "boot-ok modified state file on error: $bad"
done
STATE_MAX="$TMP_ROOT/state_max.json"
printf '%s\n' '{"active":"a","healthy":"a","pending":"b","attempts":255}' > "$STATE_MAX"
BEGONIAR_BOOT_STATE_PATH="$STATE_MAX" sh "$BOOT_OK" >/dev/null
grep -q '"active": "b"' "$STATE_MAX" || fail "boot-ok rejected valid u8 max attempts=255"
grep -q '"attempts": 0' "$STATE_MAX" || fail "boot-ok did not reset attempts from 255"
pass "begoniar-boot-ok enforces u8 attempts and rejects malformed JSON corpus"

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

# --- Test 7b: deploy.sh rejects out-of-range u8 attempts (>255) ---
DATA7B="$TMP_ROOT/data7b"
mkdir -p "$DATA7B"
for bad_attempts in 256 999 01 -1; do
    cat > "$DATA7B/boot-state.json" <<EOF
{
  "active": "a",
  "healthy": "a",
  "pending": null,
  "attempts": $bad_attempts
}
EOF
    if BEGONIAR_DATA_DIR="$DATA7B" sh "$DEPLOY" "root@fake" "$FAKE_SQSH" >/dev/null 2>&1; then
        fail "deploy.sh accepted invalid attempts=$bad_attempts"
    fi
done
pass "deploy.sh rejects non-u8 attempts values"

# --- Test 7c: deploy.sh verifies post-flash boot.img SHA256 readback ---
DATA7C="$TMP_ROOT/data7c"
mkdir -p "$DATA7C"
cat > "$DATA7C/boot-state.json" <<'EOF'
{
  "active": "a",
  "healthy": "a",
  "pending": null,
  "attempts": 0
}
EOF
BOOT7C="$TMP_ROOT/boot7c.img"
REC7C="$TMP_ROOT/rec7c.img"
NEW_BOOT7C="$TMP_ROOT/new_boot7c.img"
printf 'original-boot-7c00' > "$BOOT7C"
printf 'old-recovery-7c00' > "$REC7C"
printf 'new-boot-image-7c' > "$NEW_BOOT7C"
SSH_LOG_7C="$TMP_ROOT/ssh7c.log"
SSH_LOG="$SSH_LOG_7C" BEGONIAR_DATA_DIR="$DATA7C" BEGONIAR_BOOT_DEV="$BOOT7C" BEGONIAR_RECOVERY_DEV="$REC7C" \
    sh "$DEPLOY" "root@fake" "$FAKE_SQSH" "$NEW_BOOT7C" >/dev/null
grep -q 'post-flash SHA256 mismatch' "$SSH_LOG_7C" || fail "deploy.sh did not perform post-flash SHA256 readback verification"
pass "deploy.sh verifies post-flash boot.img SHA256 readback"

# --- Test 8: begoniar-firewall enforces atomic wlan0 default-deny (IPv4 + IPv6) and trusted-only services ---
FIREWALL="rootfs/overlay/usr/local/bin/begoniar-firewall"
IPT_LOG="$TMP_ROOT/iptables-restore.log"
IP6T_LOG="$TMP_ROOT/ip6tables-restore.log"
IPT_CALLS="$TMP_ROOT/iptables-restore.calls"
cat > "$FAKE_BIN/iptables-legacy-restore" <<EOF
#!/bin/sh
printf 'v4:%s\n' "\$*" >> "$IPT_CALLS"
if [ "\${1:-}" = "--test" ]; then
    cat >/dev/null
    exit "\${IPT_TEST_RC:-0}"
fi
cat >> "$IPT_LOG"
EOF
cat > "$FAKE_BIN/ip6tables-legacy-restore" <<EOF
#!/bin/sh
printf 'v6:%s\n' "\$*" >> "$IPT_CALLS"
if [ "\${1:-}" = "--test" ]; then
    cat >/dev/null
    exit "\${IP6T_TEST_RC:-0}"
fi
cat >> "$IP6T_LOG"
EOF
chmod +x "$FAKE_BIN/iptables-legacy-restore" "$FAKE_BIN/ip6tables-legacy-restore"

# Verify failing --test aborts BEFORE committing rules.
if IPTABLES_RESTORE="$FAKE_BIN/iptables-legacy-restore" IP6TABLES_RESTORE="$FAKE_BIN/ip6tables-legacy-restore" \
    IPT_TEST_RC=1 sh "$FIREWALL" >/dev/null 2>&1; then
    fail "firewall succeeded despite --test failure"
fi
[ ! -s "$IPT_LOG" ] || fail "firewall committed rules despite --test failure"

# Verify invalid interface / port rejected.
if IPTABLES_RESTORE="$FAKE_BIN/iptables-legacy-restore" IP6TABLES_RESTORE="$FAKE_BIN/ip6tables-legacy-restore" \
    WAN_IF="wlan0;id" sh "$FIREWALL" >/dev/null 2>&1; then
    fail "firewall accepted unsafe WAN_IF"
fi
if IPTABLES_RESTORE="$FAKE_BIN/iptables-legacy-restore" IP6TABLES_RESTORE="$FAKE_BIN/ip6tables-legacy-restore" \
    ALLOWED_TCP_PORTS="22;id" sh "$FIREWALL" >/dev/null 2>&1; then
    fail "firewall accepted unsafe ALLOWED_TCP_PORTS"
fi

: > "$IPT_CALLS"
IPTABLES_RESTORE="$FAKE_BIN/iptables-legacy-restore" IP6TABLES_RESTORE="$FAKE_BIN/ip6tables-legacy-restore" sh "$FIREWALL"
grep -qx 'v4:--test' "$IPT_CALLS" || fail "firewall did not run iptables-legacy-restore --test"
grep -qx 'v6:--test' "$IPT_CALLS" || fail "firewall did not run ip6tables-legacy-restore --test"
for pair in "$IPT_LOG:icmp" "$IP6T_LOG:icmpv6"; do
    log="${pair%%:*}"
    icmp_proto="${pair#*:}"
    grep -qx '\*filter' "$log" || fail "firewall ($icmp_proto) missing *filter table header"
    grep -qx ':INPUT DROP \[0:0\]' "$log" || fail "firewall ($icmp_proto) did not set INPUT DROP"
    grep -qx ':OUTPUT ACCEPT \[0:0\]' "$log" || fail "firewall ($icmp_proto) did not keep OUTPUT ACCEPT"
    grep -qx -- '-A INPUT -i lo -j ACCEPT' "$log" || fail "firewall ($icmp_proto) did not allow loopback"
    grep -qx -- '-A INPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT' "$log" || fail "firewall ($icmp_proto) did not allow established/related"
    for iface in tailscale0 usb0; do
        grep -qx -- "-A INPUT -i $iface -p $icmp_proto -j ACCEPT" "$log" || fail "firewall missing $iface $icmp_proto allow"
        grep -qx -- "-A INPUT -i $iface -p tcp --dport 22 -j ACCEPT" "$log" || fail "firewall ($icmp_proto) missing $iface:22 allow"
    done
    if grep -q -- 'podman+' "$log"; then
        fail "firewall ($icmp_proto) unexpectedly referenced podman+"
    fi
    if [ "$icmp_proto" = "icmp" ]; then
        dhcp_line=$(grep -n -x -- '-A INPUT -i wlan0 -p udp --sport 67 --dport 68 -j ACCEPT' "$log" | cut -d: -f1 || true)
        drop_line=$(grep -n -x -- '-A INPUT -i wlan0 -j DROP' "$log" | cut -d: -f1 || true)
        [ -n "$dhcp_line" ] || fail "firewall (icmp) missing wlan0 DHCP renewal allow rule"
        [ -n "$drop_line" ] || fail "firewall (icmp) missing explicit wlan0 DROP"
        [ "$dhcp_line" -lt "$drop_line" ] || fail "firewall (icmp) DHCP renewal rule must appear before wlan0 DROP"
        if grep -v -x -- '-A INPUT -i wlan0 -p udp --sport 67 --dport 68 -j ACCEPT' "$log" | grep -q -- '-i wlan0 .*ACCEPT'; then
            fail "firewall (icmp) unexpectedly allowed other inbound traffic on wlan0"
        fi
    else
        if grep -q -- '-i wlan0 .*ACCEPT' "$log"; then
            fail "firewall ($icmp_proto) unexpectedly allowed inbound on wlan0"
        fi
    fi
    grep -qx -- '-A INPUT -i wlan0 -j DROP' "$log" || fail "firewall ($icmp_proto) missing explicit wlan0 DROP"
    grep -qx 'COMMIT' "$log" || fail "firewall ($icmp_proto) missing COMMIT"
done
grep -q 'need .*begoniar-firewall' rootfs/overlay/etc/init.d/begoniar-boot-ok || fail "begoniar-boot-ok does not depend on begoniar-firewall"
pass "begoniar-firewall enforces atomic wlan0 default-deny (IPv4+IPv6), IPv4 DHCP renewal, trusted-only ports, and boot-ok dependency"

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
WMT_WIFI_FAKE="$TMP_ROOT/wmtWifi"
touch "$STPWMT_FAKE" "$WMT_WIFI_FAKE"
FAKE_WGET="$FAKE_BIN/wget"
cat > "$FAKE_WGET" <<'EOF'
#!/bin/sh
echo "begoniar_wmtd_ready 1"
EOF
chmod +x "$FAKE_WGET"
PATH="$FAKE_BIN:$PATH" MOD_DIR="$MOD_DIR" FIRMWARE_DIR="$FW_DIR" STPWMT_DEV="$STPWMT_FAKE" WMT_WIFI_DEV="$WMT_WIFI_FAKE" INSMOD="$FAKE_BIN/insmod" \
    sh "$WIFI_MODS" post

[ "$(cat "$WMT_WIFI_FAKE")" = "1" ] || fail "wifi-modules did not write 1 to WMT_WIFI_DEV"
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

grep -qx -- "--state=$TS_STATE/tailscaled.state --socket=$TS_SOCK --tun=tailscale0 --no-logs-no-support" "$TS_LOG" \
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

# --- Test 12: begoniar-sysctl ---
SYSCTL_WRAP="rootfs/overlay/usr/local/bin/begoniar-sysctl"
SYSCTL_LOG="$TMP_ROOT/sysctl.log"
FAKE_SYSBLK="$TMP_ROOT/sysblk"
mkdir -p "$FAKE_SYSBLK/sdc/queue"
printf 'noop deadline [cfq]\n' > "$FAKE_SYSBLK/sdc/queue/scheduler"
printf '128\n' > "$FAKE_SYSBLK/sdc/queue/read_ahead_kb"
cat > "$FAKE_BIN/sysctl" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$SYSCTL_LOG"
EOF
chmod +x "$FAKE_BIN/sysctl"
SYSCTL_BIN="$FAKE_BIN/sysctl" BEGONIAR_SYSCTL_CONF="rootfs/overlay/etc/sysctl.d/99-begoniar.conf" \
    BEGONIAR_SYS_BLOCK_DIR="$FAKE_SYSBLK" sh "$SYSCTL_WRAP"
grep -qx -- '-w net.ipv4.tcp_congestion_control=bbr' "$SYSCTL_LOG" || fail "begoniar-sysctl did not apply bbr"
grep -qx -- '-w vm.dirty_writeback_centisecs=6000' "$SYSCTL_LOG" || fail "begoniar-sysctl did not apply dirty_writeback_centisecs"
[ "$(cat "$FAKE_SYSBLK/sdc/queue/scheduler")" = "noop" ] || fail "begoniar-sysctl did not switch sdc scheduler to noop"
[ "$(cat "$FAKE_SYSBLK/sdc/queue/read_ahead_kb")" = "256" ] || fail "begoniar-sysctl did not set sdc read_ahead_kb to 256"
pass "begoniar-sysctl tunes kernel/UFS"

# --- Test 13: begoniar-wpa validates config, interface, and nl80211 args ---
WPA_WRAP="rootfs/overlay/usr/local/bin/begoniar-wpa"
WPA_LOG="$TMP_ROOT/wpa.log"
WPA_CONF="$TMP_ROOT/wpa_supplicant.conf"
WPA_CTRL="$TMP_ROOT/wpa-run"
WPA_SYSNET="$TMP_ROOT/sysnet"
mkdir -p "$WPA_SYSNET"

cat > "$FAKE_BIN/wpa_supplicant" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$WPA_LOG"
EOF
chmod +x "$FAKE_BIN/wpa_supplicant"

if WPA_SUPPLICANT_BIN="$FAKE_BIN/wpa_supplicant" WPA_CONF="$TMP_ROOT/missing-wpa.conf" \
    WPA_CTRL_DIR="$WPA_CTRL" SYS_NET_DIR="$WPA_SYSNET" WAIT_SECS=0 \
    sh "$WPA_WRAP" >/dev/null 2>&1; then
    fail "begoniar-wpa accepted missing config file"
fi

printf 'ctrl_interface=/run/wpa_supplicant\n' > "$WPA_CONF"
if WPA_SUPPLICANT_BIN="$FAKE_BIN/wpa_supplicant" WPA_CONF="$WPA_CONF" \
    WPA_CTRL_DIR="$WPA_CTRL" SYS_NET_DIR="$WPA_SYSNET" WAIT_SECS=0 \
    sh "$WPA_WRAP" >/dev/null 2>&1; then
    fail "begoniar-wpa accepted missing wlan0 interface"
fi

mkdir -p "$WPA_SYSNET/wlan0"
WPA_SUPPLICANT_BIN="$FAKE_BIN/wpa_supplicant" WPA_CONF="$WPA_CONF" \
    WPA_CTRL_DIR="$WPA_CTRL" SYS_NET_DIR="$WPA_SYSNET" WAIT_SECS=0 \
    sh "$WPA_WRAP"

grep -qx -- "-D nl80211 -i wlan0 -c $WPA_CONF" "$WPA_LOG" \
    || fail "begoniar-wpa passed unexpected args: $(cat "$WPA_LOG")"
WPA_PERM=$(stat -f '%OLp' "$WPA_CTRL" 2>/dev/null || stat -c '%a' "$WPA_CTRL")
[ "$WPA_PERM" = "750" ] || fail "begoniar-wpa ctrl dir perm was $WPA_PERM, expected 750"
pass "begoniar-wpa validates config, wlan0, and nl80211 args"

# --- Test 14: begoniar-wlan-dhcp validates script, wlan0, and udhcpc args ---
DHCP_WRAP="rootfs/overlay/usr/local/bin/begoniar-wlan-dhcp"
DHCP_LOG="$TMP_ROOT/dhcp.log"
DHCP_SCRIPT="$TMP_ROOT/udhcpc.script"
DHCP_SYSNET="$TMP_ROOT/dhcp-sysnet"
mkdir -p "$DHCP_SYSNET"

cat > "$FAKE_BIN/udhcpc" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >> "$DHCP_LOG"
EOF
chmod +x "$FAKE_BIN/udhcpc"

if UDHCPC_BIN="$FAKE_BIN/udhcpc" UDHCPC_SCRIPT="$TMP_ROOT/missing-udhcpc.script" \
    SYS_NET_DIR="$DHCP_SYSNET" WAIT_SECS=0 \
    sh "$DHCP_WRAP" >/dev/null 2>&1; then
    fail "begoniar-wlan-dhcp accepted missing script"
fi

printf '#!/bin/sh\n' > "$DHCP_SCRIPT"
chmod 0644 "$DHCP_SCRIPT"
if UDHCPC_BIN="$FAKE_BIN/udhcpc" UDHCPC_SCRIPT="$DHCP_SCRIPT" \
    SYS_NET_DIR="$DHCP_SYSNET" WAIT_SECS=0 \
    sh "$DHCP_WRAP" >/dev/null 2>&1; then
    fail "begoniar-wlan-dhcp accepted non-executable script"
fi

chmod 0755 "$DHCP_SCRIPT"
if UDHCPC_BIN="$FAKE_BIN/udhcpc" UDHCPC_SCRIPT="$DHCP_SCRIPT" \
    SYS_NET_DIR="$DHCP_SYSNET" WAIT_SECS=0 \
    sh "$DHCP_WRAP" >/dev/null 2>&1; then
    fail "begoniar-wlan-dhcp accepted missing wlan0 interface"
fi

mkdir -p "$DHCP_SYSNET/wlan0"
UDHCPC_BIN="$FAKE_BIN/udhcpc" UDHCPC_SCRIPT="$DHCP_SCRIPT" \
    SYS_NET_DIR="$DHCP_SYSNET" WAIT_SECS=0 \
    sh "$DHCP_WRAP"

grep -qx -- "-i wlan0 -s $DHCP_SCRIPT -f -R" "$DHCP_LOG" \
    || fail "begoniar-wlan-dhcp passed unexpected args: $(cat "$DHCP_LOG")"
pass "begoniar-wlan-dhcp validates script, wlan0, and udhcpc args"

# --- Test 16: begoniar-ssh-keys generates persistent 0600/0644 keys, is idempotent, and rejects bad paths ---
SSH_KEYS_BIN="rootfs/overlay/usr/local/bin/begoniar-ssh-keys"
SSH_KEYS_DIR="$TMP_ROOT/ssh-keys"
SSH_KEYS_LOG="$TMP_ROOT/ssh-keygen.log"

cat > "$FAKE_BIN/ssh-keygen" <<EOF
#!/bin/sh
printf 'ssh-keygen %s\n' "\$*" >> "$SSH_KEYS_LOG"
if [ "\${SSH_KEYGEN_FAIL:-0}" = "1" ]; then
    echo "ssh-keygen: simulated failure" >&2
    exit 1
fi
out=""
while [ "\$#" -gt 0 ]; do
    if [ "\$1" = "-f" ]; then
        out="\$2"
        shift 2
    else
        shift
    fi
done
printf 'FAKE-PRIV\n' > "\$out"
printf 'FAKE-PUB\n' > "\${out}.pub"
EOF
chmod +x "$FAKE_BIN/ssh-keygen"

if BEGONIAR_SSH_KEY_DIR="relative/ssh" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" \
    sh "$SSH_KEYS_BIN" >/dev/null 2>&1; then
    fail "begoniar-ssh-keys accepted relative dir"
fi
if BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR/../escape" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" \
    sh "$SSH_KEYS_BIN" >/dev/null 2>&1; then
    fail "begoniar-ssh-keys accepted traversal dir"
fi

if SSH_KEYGEN_FAIL=1 BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" \
    sh "$SSH_KEYS_BIN" >/dev/null 2>&1; then
    fail "begoniar-ssh-keys succeeded despite ssh-keygen failure"
fi
if ls "$SSH_KEYS_DIR"/.ssh_host_* 2>/dev/null | grep -q .; then
    fail "begoniar-ssh-keys left temp files after ssh-keygen failure"
fi

: > "$SSH_KEYS_LOG"
BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" sh "$SSH_KEYS_BIN"
for kt in ed25519 rsa; do
    [ -f "$SSH_KEYS_DIR/ssh_host_${kt}_key" ] || fail "begoniar-ssh-keys missing $kt private key"
    [ -f "$SSH_KEYS_DIR/ssh_host_${kt}_key.pub" ] || fail "begoniar-ssh-keys missing $kt public key"
    priv_perm=$(stat -f '%OLp' "$SSH_KEYS_DIR/ssh_host_${kt}_key" 2>/dev/null || stat -c '%a' "$SSH_KEYS_DIR/ssh_host_${kt}_key")
    pub_perm=$(stat -f '%OLp' "$SSH_KEYS_DIR/ssh_host_${kt}_key.pub" 2>/dev/null || stat -c '%a' "$SSH_KEYS_DIR/ssh_host_${kt}_key.pub")
    [ "$priv_perm" = "600" ] || fail "begoniar-ssh-keys $kt private perm was $priv_perm, expected 600"
    [ "$pub_perm" = "644" ] || fail "begoniar-ssh-keys $kt public perm was $pub_perm, expected 644"
done
dir_perm=$(stat -f '%OLp' "$SSH_KEYS_DIR" 2>/dev/null || stat -c '%a' "$SSH_KEYS_DIR")
[ "$dir_perm" = "700" ] || fail "begoniar-ssh-keys dir perm was $dir_perm, expected 700"
grep -q -- '-t ed25519' "$SSH_KEYS_LOG" || fail "begoniar-ssh-keys did not generate ed25519 key"
grep -q -- '-t rsa -b 3072' "$SSH_KEYS_LOG" || fail "begoniar-ssh-keys did not generate 3072-bit rsa key"

# Second run must be a no-op when keys already exist.
calls_before=$(wc -l < "$SSH_KEYS_LOG" | tr -d ' ')
BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" sh "$SSH_KEYS_BIN"
calls_after=$(wc -l < "$SSH_KEYS_LOG" | tr -d ' ')
[ "$calls_before" = "$calls_after" ] || fail "begoniar-ssh-keys regenerated existing keys"

# Stage authorized_keys into a strict 0700/0600 runtime directory (for OpenSSH StrictModes).
SSH_AUTH_SRC="$TMP_ROOT/authorized_keys"
SSH_RUN_DIR="$TMP_ROOT/run-ssh"
printf '%s\n' 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey begoniar-test' > "$SSH_AUTH_SRC"
chmod 0644 "$SSH_AUTH_SRC"

if BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" BEGONIAR_AUTHORIZED_KEYS_SRC="relative/authorized_keys" \
    BEGONIAR_SSH_RUN_DIR="$SSH_RUN_DIR" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" \
    sh "$SSH_KEYS_BIN" >/dev/null 2>&1; then
    fail "begoniar-ssh-keys accepted relative authorized_keys source"
fi
if BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" BEGONIAR_AUTHORIZED_KEYS_SRC="$SSH_AUTH_SRC" \
    BEGONIAR_SSH_RUN_DIR="$SSH_RUN_DIR/../escape" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" \
    sh "$SSH_KEYS_BIN" >/dev/null 2>&1; then
    fail "begoniar-ssh-keys accepted traversal run dir"
fi

BEGONIAR_SSH_KEY_DIR="$SSH_KEYS_DIR" BEGONIAR_AUTHORIZED_KEYS_SRC="$SSH_AUTH_SRC" \
    BEGONIAR_SSH_RUN_DIR="$SSH_RUN_DIR" SSH_KEYGEN="$FAKE_BIN/ssh-keygen" sh "$SSH_KEYS_BIN"
[ -f "$SSH_RUN_DIR/authorized_keys" ] || fail "begoniar-ssh-keys did not stage authorized_keys"
cmp -s "$SSH_AUTH_SRC" "$SSH_RUN_DIR/authorized_keys" || fail "staged authorized_keys content mismatch"
run_dir_perm=$(stat -f '%OLp' "$SSH_RUN_DIR" 2>/dev/null || stat -c '%a' "$SSH_RUN_DIR")
auth_perm=$(stat -f '%OLp' "$SSH_RUN_DIR/authorized_keys" 2>/dev/null || stat -c '%a' "$SSH_RUN_DIR/authorized_keys")
[ "$run_dir_perm" = "700" ] || fail "begoniar-ssh-keys run dir perm was $run_dir_perm, expected 700"
[ "$auth_perm" = "600" ] || fail "begoniar-ssh-keys authorized_keys perm was $auth_perm, expected 600"
pass "begoniar-ssh-keys generates persistent 0600/0644 keys, stages 0600 authorized_keys, is idempotent, and rejects bad paths"

echo "ALL SHELL TESTS PASSED"
