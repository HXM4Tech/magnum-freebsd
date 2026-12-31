#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
path_source="prompt"
noask=false

set_path_source() {
    local requested="$1"
    if [[ "$path_source" != "prompt" && "$path_source" != "$requested" ]]; then
        printf 'Options --default and --envvar are mutually exclusive.\n' >&2
        exit 2
    fi
    path_source="$requested"
}

show_help() {
    printf 'Usage: %s [-d | -e] [-y] [-h]\n' "${0##*/}"
    printf '  -d, --default  use %s without prompting\n' "$script_dir"
    printf '  -e, --envvar   use MAGNUM_BOOTSTRAP from the environment, or the default if unset\n'
    printf '  -y, --noask    skip the path prompt; use the default unless -e is also given\n'
}

while (($#)); do
    case "$1" in
        --default)
            set_path_source default
            ;;
        --envvar)
            set_path_source envvar
            ;;
        --noask)
            noask=true
            ;;
        --help)
            show_help
            exit 0
            ;;
        --*)
            printf 'Unknown option: %s\n' "$1" >&2
            show_help >&2
            exit 2
            ;;
        -?*)
            flags="${1#-}"
            while [[ -n "$flags" ]]; do
                flag="${flags:0:1}"
                flags="${flags:1}"
                case "$flag" in
                    d) set_path_source default ;;
                    e) set_path_source envvar ;;
                    y) noask=true ;;
                    h) show_help; exit 0 ;;
                    *)
                        printf 'Unknown option: -%s\n' "$flag" >&2
                        show_help >&2
                        exit 2
                        ;;
                esac
            done
            ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            show_help >&2
            exit 2
            ;;
    esac
    shift
done

if [[ "$path_source" == "prompt" && "$noask" == true ]]; then
    path_source="default"
fi

case "$path_source" in
    default) MAGNUM_BOOTSTRAP="$script_dir" ;;
    envvar) MAGNUM_BOOTSTRAP="${MAGNUM_BOOTSTRAP:-$script_dir}" ;;
    *)
        read -r -p "MAGNUM_BOOTSTRAP [${script_dir}]: " input_path
        MAGNUM_BOOTSTRAP="${input_path:-$script_dir}"
        ;;
esac

# Expand a leading ~/ without evaluating arbitrary shell input.
if [[ "$MAGNUM_BOOTSTRAP" == '~/'* ]]; then
    MAGNUM_BOOTSTRAP="$HOME/${MAGNUM_BOOTSTRAP#~/}"
fi

if ! MAGNUM_BOOTSTRAP="$(cd -- "$MAGNUM_BOOTSTRAP" 2>/dev/null && pwd -P)"; then
    printf 'Error: bootstrap directory does not exist: %s\n' "$MAGNUM_BOOTSTRAP" >&2
    exit 1
fi

image="$MAGNUM_BOOTSTRAP/build/magnum-freebsd.img"
if [[ ! -f "$image" ]]; then
    printf 'Error: VM image not found: %s\n' "$image" >&2
    exit 1
fi

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    printf 'Error: qemu-system-x86_64 was not found in PATH.\n' >&2
    exit 1
fi

available_cpus() {
    if command -v nproc >/dev/null 2>&1; then
        nproc
    elif command -v getconf >/dev/null 2>&1; then
        getconf _NPROCESSORS_ONLN
    elif command -v sysctl >/dev/null 2>&1; then
        sysctl -n hw.ncpu
    else
        printf 'Unable to determine CPU count.\n' >&2
        return 1
    fi
}

guest_cpus() {
    local host_cpus
    host_cpus="$(available_cpus)"
    if [[ ! "$host_cpus" =~ ^[0-9]+$ ]] || (( host_cpus < 1 )); then
        printf 'Unable to determine a valid CPU count.\n' >&2
        return 1
    fi
    echo $(((host_cpus + 1) / 2))
}

memory_mb() {
    local mem_mb mem_kb
    if command -v free >/dev/null 2>&1; then
        mem_mb="$(LC_ALL=C free -m | awk 'NR==2 {print $2}')"
    elif [[ -r /proc/meminfo ]]; then
        mem_kb="$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)"
        mem_mb=$((mem_kb / 1024))
    elif command -v sysctl >/dev/null 2>&1 && sysctl -n hw.physmem >/dev/null 2>&1; then
        mem_mb=$(( $(sysctl -n hw.physmem) / 1024 / 1024 ))
    else
        printf 'Unable to determine host memory size.\n' >&2
        return 1
    fi

    if [[ ! "$mem_mb" =~ ^[0-9]+$ ]] || (( mem_mb < 1 )); then
        printf 'Unable to determine a valid host memory size.\n' >&2
        return 1
    fi

    if (( mem_mb < 8192 )); then
        echo $((1024 + mem_mb * 375 / 1000))
    else
        echo $((mem_mb * 40 / 100))
    fi
}

qemu_args=(
    -m "$(memory_mb)"
    -smp "$(guest_cpus)"
    -drive "file=$image,format=raw,if=virtio"
    -netdev user,id=net0
    -device virtio-net-pci,netdev=net0
    -nographic
)

if [[ -c /dev/kvm && -r /dev/kvm && -w /dev/kvm ]]; then
    qemu_args=(-enable-kvm "${qemu_args[@]}")
fi

exec qemu-system-x86_64 "${qemu_args[@]}"
