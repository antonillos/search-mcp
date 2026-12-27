#!/usr/bin/env bash
set -euo pipefail

script_dir="$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
prefix="${PREFIX:-$HOME/.local}"
bin_dir="${BIN_DIR:-${prefix}/libexec/search-mcp}"
codex_skills="${CODEX_SKILLS_DIR:-$HOME/.agents/skills}"
opencode_skills="${OPENCODE_SKILLS_DIR:-$HOME/.config/opencode/skills}"
build=true

for option in "$@"; do
  case "$option" in
    --no-build) build=false ;;
    -h|--help)
      cat <<'EOF'
Usage: ./install.sh [--no-build]
Build and install both binaries and the Codex and OpenCode skills.
Use search-mcp agent install to register each client separately.
--no-build reuses target/release without checking freshness.
Overrides: PREFIX, BIN_DIR, CODEX_SKILLS_DIR, OPENCODE_SKILLS_DIR.
EOF
      exit 0 ;;
    *) printf 'Error: unknown install option: %s\n' "$option" >&2; exit 2 ;;
  esac
done
for path in "$prefix" "$bin_dir" "$codex_skills" "$opencode_skills"; do
  [[ "$path" = /* ]] || { printf 'Error: paths must be absolute: %s\n' "$path" >&2; exit 2; }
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
    "$pending" agent install --help >/dev/null
  else
    "$pending" --help >/dev/null
  fi
  mv -f -- "$pending" "$bin_dir/$binary"
  pending=''
done

installer="$bin_dir/search-mcp-install"
server="$bin_dir/search-mcp"
"$installer" skills --skills-dir "$codex_skills" --apply
"$installer" skills --skills-dir "$opencode_skills" --apply
printf 'Installed binary: %s\n' "$server"
printf 'Installed skills: %s and %s\n' "$codex_skills/search-mcp/SKILL.md" "$opencode_skills/search-mcp/SKILL.md"
printf 'To register a client, see: %s agent install --help\n' "$server"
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
