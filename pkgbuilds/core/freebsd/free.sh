#!/bin/bash

FREEBSD_VERSION="15.2-STABLE"

set -eu

unit="kibi"
si=0
human=0
wide=0
total=0
interval=""
count=""

usage() {
    cat << 'EOF'
Usage:
 free [options]

Options:
 -b, --bytes         show output in bytes
     --kilo          show output in kilobytes (1000)
     --mega          show output in megabytes (1000^2)
     --giga          show output in gigabytes (1000^3)
     --tera          show output in terabytes (1000^4)
     --peta          show output in petabytes (1000^5)
 -k, --kibi          show output in kibibytes (1024, default)
 -m, --mebi          show output in mebibytes (1024^2)
 -g, --gibi          show output in gibibytes (1024^3)
     --tebi          show output in tebibytes (1024^4)
     --pebi          show output in pebibytes (1024^5)
 -h, --human         show human-readable output
     --si            use powers of 1000 not 1024
 -t, --total         show total for RAM + swap
 -w, --wide          separate buffers and cache columns
 -s N, --seconds N   repeat printing every N seconds
 -c N, --count N     repeat printing N times, then exit
     --help          display this help and exit
 -V, --version       output version information and exit
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        -b|--bytes)   unit="bytes" ;;
        --kilo)       unit="kilo"; si=1 ;;
        --mega)       unit="mega"; si=1 ;;
        --giga)       unit="giga"; si=1 ;;
        --tera)       unit="tera"; si=1 ;;
        --peta)       unit="peta"; si=1 ;;
        -k|--kibi)    unit="kibi" ;;
        -m|--mebi)    unit="mebi" ;;
        -g|--gibi)    unit="gibi" ;;
        --tebi)       unit="tebi" ;;
        --pebi)       unit="pebi" ;;
        -h|--human)   human=1 ;;
        --si)         si=1 ;;
        -t|--total)   total=1 ;;
        -w|--wide)    wide=1 ;;
        -s|--seconds)
            [ $# -ge 2 ] || { echo "free: option requires an argument -- 's'" >&2; exit 1; }
            interval="$2"
            shift
            ;;
        --seconds=*)  interval="${1#*=}" ;;
        -c|--count)
            [ $# -ge 2 ] || { echo "free: option requires an argument -- 'c'" >&2; exit 1; }
            count="$2"
            shift
            ;;
        --count=*)    count="${1#*=}" ;;
        --help)       usage; exit 0 ;;
        -V|--version) echo "free (Magnum FreeBSD sysctl wrapper) - ${FREEBSD_VERSION}"; exit 0 ;;
        --)           shift; break ;;
        -[!-]?*)
            rest="${1#-}"
            while [ -n "$rest" ]; do
                c="${rest%"${rest#?}"}"
                rest="${rest#?}"
                case "$c" in
                    b) unit="bytes" ;;
                    k) unit="kibi" ;;
                    m) unit="mebi" ;;
                    g) unit="gibi" ;;
                    p) unit="pebi" ;;
                    h) human=1 ;;
                    t) total=1 ;;
                    w) wide=1 ;;
                    V) echo "free (Magnum FreeBSD sysctl wrapper) - ${FREEBSD_VERSION}"; exit 0 ;;
                    s)
                        if [ -n "$rest" ]; then
                            interval="$rest"
                            rest=""
                        elif [ $# -ge 2 ]; then
                            interval="$2"
                            shift
                        else
                            echo "free: option requires an argument -- 's'" >&2
                            exit 1
                        fi
                        ;;
                    c)
                        if [ -n "$rest" ]; then
                            count="$rest"
                            rest=""
                        elif [ $# -ge 2 ]; then
                            count="$2"
                            shift
                        else
                            echo "free: option requires an argument -- 'c'" >&2
                            exit 1
                        fi
                        ;;
                    *)
                        echo "free: invalid option -- '$c'" >&2
                        exit 1
                        ;;
                esac
            done
            ;;
        *)
            echo "free: unrecognized option '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
    shift
done

print_once() {
    pagesize=$(sysctl -n hw.pagesize)
    physmem=$(sysctl -n hw.physmem)
    free_cnt=$(sysctl -n vm.stats.vm.v_free_count)
    inact_cnt=$(sysctl -n vm.stats.vm.v_inactive_count)
    laundry_cnt=$(sysctl -n vm.stats.vm.v_laundry_count)
    bufspace=$(sysctl -n vfs.bufspace 2>/dev/null || echo 0)

    swap_line=$(swapinfo -k 2>/dev/null | awk '
        NR > 1 && $1 != "Total" { st += $2 * 1024; su += $3 * 1024 }
        END { printf "%.0f %.0f", st + 0, su + 0 }
    ')
    swap_total="${swap_line%% *}"
    swap_used="${swap_line##* }"

    awk -v ps="$pagesize" \
        -v mem_tot="$physmem" \
        -v free_c="$free_cnt" \
        -v inact_c="$inact_cnt" \
        -v laund_c="$laundry_cnt" \
        -v buf_b="$bufspace" \
        -v swp_tot="$swap_total" \
        -v swp_used="$swap_used" \
        -v unit="$unit" \
        -v si="$si" \
        -v human="$human" \
        -v wide="$wide" \
        -v show_tot="$total" '
    function div_for(u) {
        if (u == "bytes") return 1
        if (u == "kilo")  return 1000
        if (u == "mega")  return 1000^2
        if (u == "giga")  return 1000^3
        if (u == "tera")  return 1000^4
        if (u == "peta")  return 1000^5
        if (u == "mebi")  return 1024^2
        if (u == "gibi")  return 1024^3
        if (u == "tebi")  return 1024^4
        if (u == "pebi")  return 1024^5
        return 1024
    }
    function fmt(bytes,    base, idx, val, suf) {
        if (human == 1) {
            if (bytes <= 0) return "0B"
            base = (si == 1) ? 1000 : 1024
            split((si == 1) ? "B K M G T P" : "B Ki Mi Gi Ti Pi", suf, " ")
            idx = 1
            val = bytes
            while (val >= base && idx < 6) {
                val /= base
                idx++
            }
            if (val < 10 && idx > 1) return sprintf("%.1f%s", val, suf[idx])
            return sprintf("%.0f%s", val, suf[idx])
        }
        return sprintf("%.0f", bytes / div_for(unit))
    }
    BEGIN {
        mem_free = free_c * ps
        buff_cache = (inact_c + laund_c) * ps
        buffers = (buf_b > buff_cache) ? buff_cache : buf_b
        cache = buff_cache - buffers
        mem_avail = mem_free + buff_cache
        mem_used = mem_tot - mem_avail
        if (mem_used < 0) mem_used = 0
        swp_free = swp_tot - swp_used
        if (swp_free < 0) swp_free = 0

        if (wide == 1) {
            printf "%-7s %11s %11s %11s %11s %11s %11s %11s\n",
                   "", "total", "used", "free", "shared", "buffers", "cache", "available"
            printf "%-7s %11s %11s %11s %11s %11s %11s %11s\n",
                   "Mem:", fmt(mem_tot), fmt(mem_used), fmt(mem_free), fmt(0),
                   fmt(buffers), fmt(cache), fmt(mem_avail)
            printf "%-7s %11s %11s %11s\n",
                   "Swap:", fmt(swp_tot), fmt(swp_used), fmt(swp_free)
            if (show_tot == 1) {
                printf "%-7s %11s %11s %11s\n",
                       "Total:", fmt(mem_tot + swp_tot), fmt(mem_used + swp_used), fmt(mem_free + swp_free)
            }
        } else {
            printf "%-7s %11s %11s %11s %11s %11s %11s\n",
                   "", "total", "used", "free", "shared", "buff/cache", "available"
            printf "%-7s %11s %11s %11s %11s %11s %11s\n",
                   "Mem:", fmt(mem_tot), fmt(mem_used), fmt(mem_free), fmt(0),
                   fmt(buff_cache), fmt(mem_avail)
            printf "%-7s %11s %11s %11s\n",
                   "Swap:", fmt(swp_tot), fmt(swp_used), fmt(swp_free)
            if (show_tot == 1) {
                printf "%-7s %11s %11s %11s\n",
                       "Total:", fmt(mem_tot + swp_tot), fmt(mem_used + swp_used), fmt(mem_free + swp_free)
            }
        }
    }'
}

iter=0
while :; do
    print_once
    iter=$((iter + 1))
    if [ -n "$count" ] && [ "$iter" -ge "$count" ]; then
        break
    fi
    if [ -z "$interval" ]; then
        break
    fi
    printf "\n"
    sleep "$interval"
done
