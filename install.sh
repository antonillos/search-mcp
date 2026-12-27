#!/usr/bin/env bash
set -euo pipefail

script_dir="$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
prefix="${PREFIX:-$HOME/.local}"
bin_dir="${BIN_DIR:-${prefix}/libexec/search-mcp}"
codex_config="${CODEX_CONFIG:-${CODEX_HOME:-$HOME/.codex}/config.toml}"
codex_skills="${CODEX_SKILLS_DIR:-$HOME/.agents/skills}"
opencode_skills="${OPENCODE_SKILLS_DIR:-$HOME/.config/opencode/skills}"
opencode_client=opencode
build=true
force=()
roots=()

while (( $# )); do
  case "$1" in
    --root)
      (( $# >= 2 )) || { printf 'Error: --root requires a path\n' >&2; exit 2; }
      roots+=(--root "$2"); shift ;;
    --opencode-v1) opencode_client=opencode-v1 ;;
    --no-build) build=false ;;
    --force) force=(--force) ;;
    -h|--help)
      cat <<'EOF'
Usage: ./install.sh [--root ABS ...] [--no-build] [--opencode-v1] [--force]
Build locked release binaries and register Codex and OpenCode. --no-build
reuses target/release without checking freshness. --opencode-v1 selects the
older OpenCode layout. Each supplied root must be an existing absolute directory.
Without --root, reuse configured roots; a first install requires --root.
Overrides: PREFIX, BIN_DIR, CODEX_CONFIG, CODEX_SKILLS_DIR, OPENCODE_CONFIG,
OPENCODE_SKILLS_DIR, CODEX_HOME. Default PREFIX: ~/.local.
EOF
      exit 0 ;;
    *) printf 'Error: unknown install option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done
if [[ -n "${OPENCODE_CONFIG:-}" ]]; then
  opencode_config="$OPENCODE_CONFIG"
elif [[ -e "$HOME/.config/opencode/opencode.json" && -e "$HOME/.config/opencode/opencode.jsonc" ]]; then
  printf 'Error: both OpenCode config files exist; set OPENCODE_CONFIG explicitly.\n' >&2
  exit 1
elif [[ -e "$HOME/.config/opencode/opencode.jsonc" ]]; then
  opencode_config="$HOME/.config/opencode/opencode.jsonc"
else
  opencode_config="$HOME/.config/opencode/opencode.json"
fi
for path in "$bin_dir" "$codex_config" "$codex_skills" "$opencode_config" "$opencode_skills"; do
  [[ "$path" = /* ]] || { printf 'Error: paths must be absolute: %s\n' "$path" >&2; exit 2; }
done
for (( i=1; i<${#roots[@]}; i+=2 )); do
  [[ "${roots[i]}" = /* ]] || { printf 'Error: root must be absolute: %s\n' "${roots[i]}" >&2; exit 2; }
  [[ -d "${roots[i]}" ]] || { printf 'Error: root is not a directory: %s\n' "${roots[i]}" >&2; exit 2; }
done

if [[ "$build" == true ]]; then
  printf 'Building current search-mcp sources...\n'
  (cd -- "$script_dir" && cargo build --release --locked --bins --target-dir "$script_dir/target")
else
  printf 'Reusing release binaries without checking source freshness.\n' >&2
fi
for binary in search-mcp search-mcp-install; do
  [[ -x "$script_dir/target/release/$binary" ]] || { printf 'Error: missing executable release binary: %s\n' "$binary" >&2; exit 1; }
  [[ ! -L "$bin_dir/$binary" && ( ! -e "$bin_dir/$binary" || -f "$bin_dir/$binary" ) ]] || { printf 'Error: unsafe binary destination: %s\n' "$bin_dir/$binary" >&2; exit 1; }
done
mkdir -p -- "$bin_dir"
bin_dir="$(CDPATH= cd -- "$bin_dir" && pwd -P)"
pending=''
trap 'if [[ -n "$pending" ]]; then rm -f -- "$pending"; fi' EXIT
for binary in search-mcp search-mcp-install; do
  pending="$(mktemp "$bin_dir/.$binary.XXXXXX")"
  install -m 755 -- "$script_dir/target/release/$binary" "$pending"
  if [[ "$binary" == search-mcp ]]; then
    "$pending" --root "$script_dir" </dev/null >/dev/null
  else
    "$pending" --help >/dev/null
  fi
  mv -f -- "$pending" "$bin_dir/$binary"
  pending=''
done

installer="$bin_dir/search-mcp-install"
server="$bin_dir/search-mcp"
codex_args=(codex --config "$codex_config" --skills-dir "$codex_skills" --server "$server" --fallback-client "$opencode_client" --fallback-config "$opencode_config" ${roots[@]+"${roots[@]}"} ${force[@]+"${force[@]}"})
opencode_args=("$opencode_client" --config "$opencode_config" --skills-dir "$opencode_skills" --server "$server" --fallback-client codex --fallback-config "$codex_config" ${roots[@]+"${roots[@]}"} ${force[@]+"${force[@]}"})
"$installer" "${codex_args[@]}" >/dev/null
"$installer" "${opencode_args[@]}" >/dev/null
apply_registration() {
  local output line
  if output=$("$installer" "$@" --apply); then
    while IFS= read -r line; do
      case "$line" in
        "Backup: "*) printf '%s\n' "$line" ;;
      esac
    done <<< "$output"
  else
    printf '%s\n' "$output" >&2
    return 1
  fi
}
apply_registration "${codex_args[@]}"
apply_registration "${opencode_args[@]}"
printf 'Installed binary: %s\n' "$server"
printf 'Installed skills: %s and %s\n' "$codex_skills/search-mcp/SKILL.md" "$opencode_skills/search-mcp/SKILL.md"
printf 'Registered search-mcp. Reload Codex and OpenCode.\n'
launcher_dir="${prefix}/bin"
mkdir -p -- "$launcher_dir"
launcher="$launcher_dir/search-mcp"
if [[ ! "$launcher" -ef "$server" ]]; then
  if [[ -e "$launcher" || -L "$launcher" ]]; then
    printf 'Leaving existing command at %s. Use %s directly.\n' "$launcher" "$server" >&2
  elif ! ln -s -- "$server" "$launcher"; then
    printf 'Could not install command link. Use %s directly.\n' "$server" >&2
  fi
fi
if [[ "$launcher" -ef "$server" ]]; then
  printf 'Command available at: %s\n' "$launcher"
fi
