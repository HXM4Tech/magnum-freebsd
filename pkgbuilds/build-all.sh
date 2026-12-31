#!/usr/bin/env bash
# Build Magnum package recipes in dependency order.

set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_DIR="$(cd -- "$ROOT_DIR/.." && pwd -P)"

usage() {
    cat <<'EOF'
Usage: build-all.sh [OPTIONS]

Build Magnum package recipes in dependency order.

Options:
  -r, --repo <core|extra>   Build only this recipe repo (repeatable)
  -p, --print-order         Print the dependency order without building
  --makepkg-arg <arg>       Pass an additional argument to makepkg (repeatable)
  -h, --help                Show this help message and exit

When building (without -p/--print-order), run as root: built dependencies are
installed with 'pacman -Udd', and makepkg is run via 'su builder -c'.
EOF
}

die() {
    printf 'build-all: %s\n' "$*" >&2
    exit 1
}

trap 'printf "\nbuild-all: interrupted\n" >&2; exit 130' INT

dependency_name() {
    local dep="$1"
    dep="${dep%%=*}"
    dep="${dep%%>*}"
    dep="${dep%%<*}"
    printf '%s\n' "$dep"
}

trim() {
    local s="$1"
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s\n' "$s"
}

shell_quote() {
    local s="$1"
    s="${s//\'/\'\\\'\'}"
    printf "'%s'" "$s"
}

run_as_builder() {
    local cmd="" arg
    for arg in "$@"; do
        if [[ -n "$cmd" ]]; then
            cmd+=" "
        fi
        cmd+="$(shell_quote "$arg")"
    done
    su builder -c "$cmd"
}

declare -a SELECTED_REPOS=()
declare -A REPO_SEEN=()
PRINT_ORDER=0
declare -a MAKEPKG_ARGS=()

add_repo() {
    local r="$1"
    case "$r" in
        core|extra) ;;
        *) die "invalid repo '$r' (expected 'core' or 'extra')" ;;
    esac
    if [[ -z "${REPO_SEEN[$r]:-}" ]]; then
        REPO_SEEN["$r"]=1
        SELECTED_REPOS+=("$r")
    fi
}

while (( $# > 0 )); do
    case "$1" in
        -r|--repo)
            (( $# >= 2 )) || die "$1 requires a value (core or extra)"
            add_repo "$2"
            shift 2
            ;;
        --repo=*)
            add_repo "${1#--repo=}"
            shift
            ;;
        -p|--print-order)
            PRINT_ORDER=1
            shift
            ;;
        --makepkg-arg)
            (( $# >= 2 )) || die "--makepkg-arg requires a value"
            MAKEPKG_ARGS+=("$2")
            shift 2
            ;;
        --makepkg-arg=*)
            MAKEPKG_ARGS+=("${1#--makepkg-arg=}")
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown argument: $1"
            ;;
    esac
done

if (( ${#SELECTED_REPOS[@]} == 0 )); then
    SELECTED_REPOS=(core extra)
fi

declare -A BOOTSTRAP_PROVIDED=()

read_bootstrap_provided() {
    local path="$ROOT_DIR/bootstrap-provided.txt"
    local line pkg
    [[ -f "$path" ]] || die "missing $path"
    while IFS= read -r line || [[ -n "$line" ]]; do
        line="${line%%#*}"
        pkg="$(trim "$line")"
        [[ -n "$pkg" ]] && BOOTSTRAP_PROVIDED["$pkg"]=1
    done < "$path"
}

read_metadata() {
    local pkgbuild="$1"
    local metadata_script
    metadata_script='
source "$1" >/dev/null || exit $?
for name in "${pkgname[@]}"; do
    [ -n "$name" ] && printf "PKGNAME\t%s\n" "$name"
done
for dep in "${depends[@]}"; do
    [ -n "$dep" ] && printf "DEP\t%s\n" "$dep"
done
for dep in "${makedepends[@]}"; do
    [ -n "$dep" ] && printf "DEP\t%s\n" "$dep"
done
for dep in "${checkdepends[@]}"; do
    [ -n "$dep" ] && printf "DEP\t%s\n" "$dep"
done
'
    bash -c "$metadata_script" "build-all.sh" "$pkgbuild"
}

declare -A RECIPE_DIR=()
declare -A RECIPE_GROUP=()
declare -A RECIPE_RAW_DEPS=()
declare -A PROVIDER=()
declare -A GRAPH_DEPS=()
declare -a ALL_RECIPES=()

collect_recipes() {
    local group group_dir recipe recipe_name pkgbuild
    local line key value has_pkg
    local -a pkgnames deps

    for repo in "${SELECTED_REPOS[@]}"; do
        group_dir="$ROOT_DIR/$repo"
        [[ -d "$group_dir" ]] || die "missing recipe repo directory: $group_dir"
        for recipe in "$group_dir"/*; do
            [[ -d "$recipe" ]] || continue
            pkgbuild="$recipe/PKGBUILD"
            [[ -f "$pkgbuild" ]] || continue

            recipe_name="${recipe##*/}"
            if [[ -n "${RECIPE_DIR[$recipe_name]:-}" ]]; then
                die "duplicate recipe name '$recipe_name': ${RECIPE_DIR[$recipe_name]} and $recipe"
            fi

            pkgnames=()
            deps=()
            has_pkg=0
            local -A seen_dep=()
            local metadata
            metadata="$(read_metadata "$pkgbuild")" || die "failed to read metadata from $pkgbuild"
            while IFS=$'\t' read -r key value; do
                case "$key" in
                    PKGNAME)
                        pkgnames+=("$value")
                        has_pkg=1
                        ;;
                    DEP)
                        if [[ -z "${seen_dep[$value]:-}" ]]; then
                            seen_dep["$value"]=1
                            deps+=("$value")
                        fi
                        ;;
                esac
            done <<< "$metadata"
            unset seen_dep

            (( has_pkg )) || die "$pkgbuild declares no pkgname"

            RECIPE_DIR["$recipe_name"]="$recipe"
            RECIPE_GROUP["$recipe_name"]="$repo"
            RECIPE_RAW_DEPS["$recipe_name"]="${deps[*]-}"
            ALL_RECIPES+=("$recipe_name")

            local name
            for name in "${pkgnames[@]}"; do
                if [[ -n "${PROVIDER[$name]:-}" && "${PROVIDER[$name]}" != "$recipe_name" ]]; then
                    die "package $name has multiple recipes: ${RECIPE_DIR[${PROVIDER[$name]}]} and $recipe"
                fi
                PROVIDER["$name"]="$recipe_name"
            done
        done
    done

    local dep dep_name provider
    for recipe_name in "${ALL_RECIPES[@]}"; do
        local -A edge_seen=()
        local -a edges=()
        for dep in ${RECIPE_RAW_DEPS[$recipe_name]}; do
            dep_name="$(dependency_name "$dep")"
            if [[ -n "${BOOTSTRAP_PROVIDED[$dep_name]:-}" ]]; then
                continue
            fi
            provider="${PROVIDER[$dep_name]:-}"
            if [[ -n "$provider" && "$provider" != "$recipe_name" && -z "${edge_seen[$provider]:-}" ]]; then
                edge_seen["$provider"]=1
                edges+=("$provider")
            fi
        done
        GRAPH_DEPS["$recipe_name"]="${edges[*]-}"
        unset edge_seen
    done
}

declare -a ORDER=()

topological_order() {
    local -A remaining=()
    local recipe dep unresolved
    local -a ready sorted_ready

    for recipe in "${ALL_RECIPES[@]}"; do
        remaining["$recipe"]=1
    done

    while (( ${#remaining[@]} > 0 )); do
        ready=()
        for recipe in "${!remaining[@]}"; do
            unresolved=0
            for dep in ${GRAPH_DEPS[$recipe]}; do
                if [[ -n "${remaining[$dep]:-}" ]]; then
                    unresolved=1
                    break
                fi
            done
            if (( unresolved == 0 )); then
                ready+=("$recipe")
            fi
        done

        if (( ${#ready[@]} == 0 )); then
            local details=""
            local -a cyc_recipes cyc_deps
            mapfile -t cyc_recipes < <(printf '%s\n' "${!remaining[@]}" | LC_ALL=C sort)
            for recipe in "${cyc_recipes[@]}"; do
                cyc_deps=()
                for dep in ${GRAPH_DEPS[$recipe]}; do
                    [[ -n "${remaining[$dep]:-}" ]] && cyc_deps+=("$dep")
                done
                mapfile -t cyc_deps < <(printf '%s\n' "${cyc_deps[@]}" | LC_ALL=C sort)
                local joined=""
                local d
                for d in "${cyc_deps[@]}"; do
                    if [[ -n "$joined" ]]; then
                        joined+=", $d"
                    else
                        joined="$d"
                    fi
                done
                if [[ -n "$details" ]]; then
                    details+="; "
                fi
                details+="$recipe: $joined"
            done
            die "dependency cycle detected ($details)"
        fi

        mapfile -t sorted_ready < <(printf '%s\n' "${ready[@]}" | LC_ALL=C sort)
        for recipe in "${sorted_ready[@]}"; do
            ORDER+=("$recipe")
            unset 'remaining[$recipe]'
        done
    done
}

dependency_available() {
    local dep="$1"
    local dep_name
    dep_name="$(dependency_name "$dep")"
    if [[ -n "${BOOTSTRAP_PROVIDED[$dep_name]:-}" ]]; then
        return 0
    fi
    command -v pacman >/dev/null 2>&1 || die "pacman was not found; run this script inside the Magnum bootstrap"
    local rc=0 stderr_out=""
    stderr_out="$(pacman -T -- "$dep" 2>&1 >/dev/null)" || rc=$?
    case "$rc" in
        0) return 0 ;;
        127) return 1 ;;
        *) die "pacman dependency check failed for $dep: $stderr_out" ;;
    esac
}

record_built_archives() {
    local recipe_dir="$1" destination="$2"
    local archive pkg_name
    local -a archives=()
    mapfile -t archives < <(
        run_as_builder bash -c 'cd -- "$1" && PKGDEST="$2" makepkg --packagelist' _ "$recipe_dir" "$destination"
    )
    for archive in "${archives[@]}"; do
        [[ -n "$archive" ]] || continue
        [[ -f "$archive" ]] || die "expected package archive not found: $archive"
        pkg_name="$(pacman -Qp --print-format '%n' -- "$archive")" \
            || die "failed to query package name from $archive"
        BUILT_ARCHIVES["$pkg_name"]="$archive"
    done
}

read_bootstrap_provided
collect_recipes
topological_order

printf 'Build order:\n'
index=1
for name in "${ORDER[@]}"; do
    relpath="${RECIPE_DIR[$name]#"$REPO_DIR/"}"
    printf '%3d. %s (%s)\n' "$index" "$name" "$relpath"
    index=$((index + 1))
done

if (( PRINT_ORDER )); then
    exit 0
fi

(( EUID == 0 )) || die "must be run as root (needed for pacman -Udd; makepkg runs as builder)"
command -v su >/dev/null 2>&1 || die "su was not found"
command -v pacman >/dev/null 2>&1 || die "pacman was not found; run this script inside the Magnum bootstrap"
command -v makepkg >/dev/null 2>&1 || die "makepkg was not found; run this script inside the Magnum bootstrap"

declare -A BUILT_ARCHIVES=()

for name in "${ORDER[@]}"; do
    recipe_dir="${RECIPE_DIR[$name]}"
    repo="${RECIPE_GROUP[$name]}"
    destination="$REPO_DIR/packages/$repo"
    mkdir -p "$destination"

    for dep in ${RECIPE_RAW_DEPS[$name]}; do
        dep_name="$(dependency_name "$dep")"
        if dependency_available "$dep"; then
            continue
        fi
        archive="${BUILT_ARCHIVES[$dep_name]:-}"
        if [[ -z "$archive" ]]; then
            die "$name requires $dep, which is neither bootstrap-provided nor built yet"
        fi
        printf '==> Installing %s for %s\n' "$dep_name" "$name"
        rc=0
        pacman -Udd --noconfirm -- "$archive" || rc=$?
        if (( rc != 0 )); then
            exit "$rc"
        fi
    done

    cmd=(makepkg --force --noconfirm --nodeps)
    if (( ${#MAKEPKG_ARGS[@]} > 0 )); then
        cmd+=("${MAKEPKG_ARGS[@]}")
    fi
    printf '\n==> Building %s\n' "$name"
    rc=0
    run_as_builder bash -c 'cd -- "$1" && export PKGDEST="$2" && shift 2 && exec "$@"' _ "$recipe_dir" "$destination" "${cmd[@]}" || rc=$?
    if (( rc != 0 )); then
        printf 'build-all: %s failed with status %d\n' "$name" "$rc" >&2
        exit "$rc"
    fi

    record_built_archives "$recipe_dir" "$destination"
done
