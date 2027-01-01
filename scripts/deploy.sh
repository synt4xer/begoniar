#!/bin/sh
set -eu

# Deploy an immutable Alpine SquashFS System Image (slot.sqsh) and optional boot.img
# to begonia over SSH while enforcing all A/B and boot/recovery safety invariants:
#   1. Stream and SHA256-verify new slot.sqsh into the inactive slot BEFORE flipping boot-state.json.
#   2. Compare new boot.img SHA256 against active boot (sdc34); skip writing boot when unchanged.
#   3. When changed, verify boot.img fits the target partition, copy active boot (sdc34) to
#      recovery (sdc1), and verify SHA256 BEFORE writing new boot.img.

HOST="${1:-}"
SQSH_PATH="${2:-out/slot.sqsh}"
BOOT_IMG_PATH="${3:-}"

BOOT_DEV="${BEGONIAR_BOOT_DEV:-/dev/sdc34}"
RECOVERY_DEV="${BEGONIAR_RECOVERY_DEV:-/dev/sdc1}"
DATA_DIR="${BEGONIAR_DATA_DIR:-/data}"
STATE_PATH="${DATA_DIR}/boot-state.json"

validate_host() {
    case "$1" in
        ""|*[!A-Za-z0-9._:@-]*)
            echo "deploy: invalid host '$1'" >&2
            exit 1
            ;;
    esac
}

validate_abs_path() {
    label="$1"
    val="$2"
    case "$val" in
        /*) ;;
        *)
            echo "deploy: $label must be an absolute path: '$val'" >&2
            exit 1
            ;;
    esac
    case "$val" in
        *[!A-Za-z0-9._/-]*)
            echo "deploy: $label contains unsafe characters: '$val'" >&2
            exit 1
            ;;
    esac
}

if [ -z "$HOST" ]; then
    echo "usage: $0 <user@host> [slot.sqsh] [boot.img]" >&2
    exit 1
fi

validate_host "$HOST"
validate_abs_path "BEGONIAR_BOOT_DEV" "$BOOT_DEV"
validate_abs_path "BEGONIAR_RECOVERY_DEV" "$RECOVERY_DEV"
validate_abs_path "BEGONIAR_DATA_DIR" "$DATA_DIR"

if [ ! -f "$SQSH_PATH" ]; then
    echo "deploy: missing SquashFS image: $SQSH_PATH" >&2
    exit 1
fi

sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

local_sqsh_sha=$(sha256_file "$SQSH_PATH")
echo "deploy: target=$HOST sqsh=$SQSH_PATH sha256=$local_sqsh_sha"

remote_state=$(ssh "$HOST" "
    set -eu
    if [ ! -f '$STATE_PATH' ]; then
        echo 'a a'
        exit 0
    fi
    awk '
    BEGIN { buf = \"\" }
    { buf = buf \" \" \$0 }
    END {
        gsub(/^[ \t\r\n]+|[ \t\r\n]+\$/, \"\", buf)
        if (substr(buf, 1, 1) != \"{\" || substr(buf, length(buf), 1) != \"}\") {
            print \"ERR: expected JSON object\" > \"/dev/stderr\"
            exit 1
        }
        inner = substr(buf, 2, length(buf) - 2)
        gsub(/^[ \t\r\n]+|[ \t\r\n]+\$/, \"\", inner)
        if (inner == \"\") {
            print \"ERR: empty JSON object\" > \"/dev/stderr\"
            exit 1
        }
        n = split(inner, pairs, \",\")
        for (i = 1; i <= n; i++) {
            p = pairs[i]
            gsub(/^[ \t\r\n]+|[ \t\r\n]+\$/, \"\", p)
            if (p == \"\") { exit 1 }
            c = index(p, \":\")
            if (c == 0) { exit 1 }
            k = substr(p, 1, c - 1)
            v = substr(p, c + 1)
            gsub(/^[ \t\r\n]+|[ \t\r\n]+\$/, \"\", k)
            gsub(/^[ \t\r\n]+|[ \t\r\n]+\$/, \"\", v)
            if (k == \"\\\"active\\\"\") {
                if (\"active\" in seen || (v != \"\\\"a\\\"\" && v != \"\\\"b\\\"\")) exit 1
                seen[\"active\"] = substr(v, 2, 1)
            } else if (k == \"\\\"healthy\\\"\") {
                if (\"healthy\" in seen || (v != \"\\\"a\\\"\" && v != \"\\\"b\\\"\")) exit 1
                seen[\"healthy\"] = substr(v, 2, 1)
            } else if (k == \"\\\"pending\\\"\") {
                if (\"pending\" in seen) exit 1
                if (v == \"null\") seen[\"pending\"] = \"\"
                else if (v == \"\\\"a\\\"\" || v == \"\\\"b\\\"\") seen[\"pending\"] = substr(v, 2, 1)
                else exit 1
            } else if (k == \"\\\"attempts\\\"\") {
                if (\"attempts\" in seen || v !~ /^(0|[1-9][0-9]*)\$/ || (v + 0) > 255) exit 1
                seen[\"attempts\"] = v
            } else {
                exit 1
            }
        }
        if (!(\"active\" in seen) || !(\"healthy\" in seen) || !(\"pending\" in seen) || !(\"attempts\" in seen)) exit 1
        print seen[\"active\"] \" \" seen[\"healthy\"]
    }
    ' '$STATE_PATH'
")

remote_active=$(printf '%s\n' "$remote_state" | awk '{print $1}')
remote_healthy=$(printf '%s\n' "$remote_state" | awk '{print $2}')

case "$remote_active" in
    a) next_slot="b" ;;
    b) next_slot="a" ;;
    *)
        echo "deploy: unexpected active slot '$remote_active'" >&2
        exit 1
        ;;
esac

case "$remote_healthy" in
    a|b) ;;
    *)
        echo "deploy: unexpected healthy slot '$remote_healthy'" >&2
        exit 1
        ;;
esac

remote_slot_path="${DATA_DIR}/slot-${next_slot}.sqsh"
remote_tmp_path="${remote_slot_path}.tmp"

echo "deploy: active=$remote_active healthy=$remote_healthy -> staging inactive slot=$next_slot ($remote_slot_path)"

ssh "$HOST" "cat > '$remote_tmp_path'" < "$SQSH_PATH"

ssh "$HOST" "
    set -eu
    got=\$(sha256sum '$remote_tmp_path' | awk '{print \$1}')
    if [ \"\$got\" != '$local_sqsh_sha' ]; then
        echo \"deploy: SHA256 mismatch for slot $next_slot (expected $local_sqsh_sha, got \$got)\" >&2
        rm -f '$remote_tmp_path'
        exit 1
    fi
    sync '$remote_tmp_path' 2>/dev/null || sync
    mv -f '$remote_tmp_path' '$remote_slot_path'
    sync '$DATA_DIR' 2>/dev/null || sync
    echo \"deploy: verified and staged $remote_slot_path\"
"

if [ -n "$BOOT_IMG_PATH" ]; then
    if [ ! -f "$BOOT_IMG_PATH" ]; then
        echo "deploy: missing boot.img: $BOOT_IMG_PATH" >&2
        exit 1
    fi
    local_boot_sha=$(sha256_file "$BOOT_IMG_PATH")
    boot_size=$(wc -c < "$BOOT_IMG_PATH" | tr -d ' ')
    echo "deploy: checking boot.img ($boot_size bytes, sha256=$local_boot_sha)"

    boot_action=$(ssh "$HOST" "
        set -eu
        if command -v blockdev >/dev/null 2>&1 && [ -b '$BOOT_DEV' ]; then
            part_size=\$(blockdev --getsize64 '$BOOT_DEV')
        else
            part_size=\$(wc -c < '$BOOT_DEV' | tr -d ' ')
        fi
        if [ '$boot_size' -gt \"\$part_size\" ]; then
            echo 'TOO_LARGE'
            exit 0
        fi
        active_sha=\$(head -c '$boot_size' '$BOOT_DEV' | sha256sum | awk '{print \$1}')
        if [ \"\$active_sha\" = '$local_boot_sha' ]; then
            echo 'SKIP'
        else
            echo 'UPDATE'
        fi
    ")

    case "$boot_action" in
        TOO_LARGE)
            echo "deploy: boot.img ($boot_size bytes) exceeds target partition $BOOT_DEV" >&2
            exit 1
            ;;
        SKIP)
            echo "deploy: boot.img unchanged on $BOOT_DEV; skipping flash"
            ;;
        UPDATE)
            echo "deploy: boot.img changed; backing up $BOOT_DEV -> $RECOVERY_DEV before flashing"
            ssh "$HOST" "
                set -eu
                dd if='$BOOT_DEV' of='$RECOVERY_DEV' bs=4M conv=fsync
                src_sha=\$(sha256sum '$BOOT_DEV' | awk '{print \$1}')
                bak_sha=\$(sha256sum '$RECOVERY_DEV' | awk '{print \$1}')
                if [ \"\$src_sha\" != \"\$bak_sha\" ]; then
                    echo 'deploy: recovery backup verification failed; aborting boot flash' >&2
                    exit 1
                fi
            "
            ssh "$HOST" "dd of='$BOOT_DEV' bs=4M conv=fsync" < "$BOOT_IMG_PATH"
            ssh "$HOST" "
                set -eu
                written_sha=\$(head -c '$boot_size' '$BOOT_DEV' | sha256sum | awk '{print \$1}')
                if [ \"\$written_sha\" != '$local_boot_sha' ]; then
                    echo \"deploy: post-flash SHA256 mismatch on $BOOT_DEV (expected $local_boot_sha, got \$written_sha)\" >&2
                    exit 1
                fi
            "
            echo "deploy: flashed and verified new boot.img on $BOOT_DEV after recovery backup"
            ;;
        *)
            echo "deploy: unexpected boot check result '$boot_action'" >&2
            exit 1
            ;;
    esac
fi

# Atomically switch boot-state.json to mark the inactive slot as pending while preserving healthy.
ssh "$HOST" "
    set -eu
    tmp='${DATA_DIR}/.boot-state.json.tmp.\$\$'
    cat > \"\$tmp\" <<EOF
{
  \"active\": \"$remote_active\",
  \"healthy\": \"$remote_healthy\",
  \"pending\": \"$next_slot\",
  \"attempts\": 0
}
EOF
    sync \"\$tmp\" 2>/dev/null || sync
    mv -f \"\$tmp\" '$STATE_PATH'
    sync '$DATA_DIR' 2>/dev/null || sync
    echo 'deploy: boot-state.json updated (healthy=$remote_healthy, pending=$next_slot, attempts=0)'
"
