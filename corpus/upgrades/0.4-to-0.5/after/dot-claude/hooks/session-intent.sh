#!/usr/bin/env bash
# docsys-template: 0.19.1
# session-intent.sh — UserPromptSubmit hook; the routing text once per
# session, from `docsys hook user-prompt-submit` (work types for a project,
# the four organs for a knowledge base — the root's profile decides).
# A docsys that cannot be installed is said once per session, on stdout,
# which joins the context on this event; the agent installs nothing (D-144).
docsys_missing() { echo "docsys: $docsys_why, so the documentation checks of this repository do not run in this session. Do not install docsys yourself; tell the person once that \`$docsys_install\` installs it."; }
cd "${CLAUDE_PROJECT_DIR:-.}" || exit 0
docsys_payload=$(cat)
# the version this tree pins runs: the docsys on the PATH that names it, else the installed one, first on the PATH; a missing or older docsys is installed first, and one that cannot be is said in one line, never a stop (D-144)
docsys_pin=$(sed -n '1{s/[[:space:]]//g;p;}' "${DOCS_ROOT:-docs}/.docsys-version" 2>/dev/null) || :
docsys_at="${DOCSYS_HOME:-${HOME:-}/.docsys}/versions/$docsys_pin"
docsys_install="bash ${DOCS_ROOT:-docs}/.docsys-install"
[ -f "${DOCS_ROOT:-docs}/.docsys-install" ] || docsys_install="cargo install docsys${docsys_pin:+ --version $docsys_pin} --locked"
docsys_why=
if [ -z "$docsys_pin" ]; then
  command -v docsys >/dev/null || docsys_why="docsys is not installed"
else
  case "$(docsys --version 2>/dev/null || :)" in
    "docsys $docsys_pin "*) ;;
    *) if [ -x "$docsys_at/bin/docsys" ]; then PATH="$docsys_at/bin:$PATH"; else docsys_why="docsys $docsys_pin, the version this tree pins, is not installed"; fi ;;
  esac
fi
docsys_get() {
  [ -n "$docsys_pin" ] && [ -z "${DOCSYS_NO_AUTO_INSTALL:-}" ] || return 0
  if [ -f "${DOCS_ROOT:-docs}/.docsys-install" ]; then
    docsys_said=$(bash "${DOCS_ROOT:-docs}/.docsys-install" 2>&1 </dev/null) || :
  elif false; then
    echo "docsys: $docsys_why; installing it once: $docsys_install" >&2
    docsys_said=$(cargo install docsys --version "$docsys_pin" --locked --root "$docsys_at" 2>&1 </dev/null) || :
  else
    return 0
  fi
  if [ -x "$docsys_at/bin/docsys" ]; then
    PATH="$docsys_at/bin:$PATH"
    docsys_why=
    echo "docsys: installed docsys $docsys_pin, the version this tree pins, in $docsys_at/bin" >&2
  else
    docsys_why="docsys $docsys_pin, the version this tree pins, could not be installed ($(printf '%s\n' "$docsys_said" | sed -n '$p'))"
  fi
}
if [ -n "$docsys_why" ]; then
  # once a session: the first relay installs and says it, the later ones are silent
  docsys_session=$(printf '%s\n' "$docsys_payload" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | sed -n '1{s/[^A-Za-z0-9_-]//g;p;}')
  docsys_mark="${TMPDIR:-/tmp}/.docsys-install-${docsys_session:-unknown}"
  [ ! -e "$docsys_mark" ] || exit 0
  : > "$docsys_mark" 2>/dev/null || :
  docsys_get
  [ -z "$docsys_why" ] || { docsys_missing; exit 0; }
fi
exec docsys hook user-prompt-submit --root "${DOCS_ROOT:-docs}" <<<"$docsys_payload"
