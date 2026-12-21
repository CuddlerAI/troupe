#!/usr/bin/env bash
set +x
set --
TRP_ROLE_CLI=$TRP_ROLE_TOOL
if [ -n "${BASH_VERSION:-}" ] && ! typeset -f "$TRP_ROLE_CLI" >/dev/null && [ -r "$HOME/.bashrc" ]; then
    builtin source "$HOME/.bashrc"
fi
set +x
cd -- "${TRP_ROLE_CWD?}" || exit 1
TRP_ROLE_EXE=$TRP_ROLE_PROGRAM
TRP_ROLE_OPTION_COUNT=$TRP_ROLE_OPTIONS
TRP_ROLE_ARGS=()
for ((TRP_ROLE_I=0; TRP_ROLE_I<${TRP_ROLE_ARGC?}; TRP_ROLE_I++)); do
    TRP_ROLE_KEY=TRP_ROLE_ARG_$TRP_ROLE_I
    if [ -n "${BASH_VERSION:-}" ]; then
        TRP_ROLE_ARGS+=("${!TRP_ROLE_KEY}")
    else
        eval 'TRP_ROLE_ARGS+=("${(P)TRP_ROLE_KEY}")'
    fi
    unset "$TRP_ROLE_KEY"
done
set -- "${TRP_ROLE_ARGS[@]}"
unset TRP_ROLE_ARGS TRP_ROLE_ARGC TRP_ROLE_I TRP_ROLE_KEY TRP_ROLE_CWD TRP_ROLE_PROGRAM TRP_ROLE_OPTIONS TRP_ROLE_TOOL
export TRP_LAUNCH_PANE=$TRP_ROLE_PANE TRP_LAUNCH_SESSION=$TRP_ROLE_SESSION TRP_LAUNCH_TOKEN=$TRP_ROLE_TOKEN
export TRP_LAUNCH_CONTROL_ID=$TRP_ROLE_CONTROL_ID
export TRP_LAUNCH_GLOBAL_HOOKS=$TRP_ROLE_GLOBAL_HOOKS TRP_LAUNCH_READONLY=$TRP_ROLE_READONLY
unset TRP_ROLE_PANE TRP_ROLE_SESSION TRP_ROLE_TOKEN TRP_ROLE_GLOBAL_HOOKS TRP_ROLE_READONLY TRP_ROLE_CONTROL_ID
if ! typeset -f "$TRP_ROLE_CLI" >/dev/null; then
    exec "$TRP_ROLE_EXE" role-binary "$TRP_ROLE_CLI" "$@"
fi
TRP_ROLE_READY=
while IFS= read -r -d '' TRP_ROLE_ENTRY; do
    case $TRP_ROLE_ENTRY in
        '') TRP_ROLE_READY=1; break ;;
        *=*) export "${TRP_ROLE_ENTRY?}" || exit 1 ;;
        *) unset "$TRP_ROLE_ENTRY" || exit 1 ;;
    esac
done < <("$TRP_ROLE_EXE" role-function-env "$TRP_ROLE_CLI" "$@" 3>&1 >/dev/null)
[ "$TRP_ROLE_READY" = 1 ] || exit 1
unset TRP_ROLE_ENTRY
shift "$((TRP_ROLE_OPTION_COUNT + 1))"
if [ "$TRP_ROLE_CLI" = codex ]; then shift; fi
"$TRP_ROLE_CLI" "$@"
