#!/bin/sh
export LC_ALL=C
scratch=$(mktemp -d "${TMPDIR:-/tmp}/trp-health.XXXXXX") || exit 1
trap 'rm -rf "$scratch"' EXIT
tool_paths=
for bin in "$HOME/.local/bin" "$HOME/.cargo/bin" "$HOME/.volta/bin" "$HOME/.fnm/current/bin" "$HOME/.gemini/antigravity-cli/bin"; do
    [ ! -d "$bin" ] || tool_paths="$tool_paths:$bin"
done
nvm_versions=$(
    for bin in "$HOME"/.nvm/versions/node/v*/bin; do
        [ -d "$bin" ] || continue
        node_dir=${bin%/bin}
        printf '%s\n' "${node_dir##*/v}"
    done | awk '/^[0-9]+\.[0-9]+\.[0-9]+$/' | sort -t. -k1,1nr -k2,2nr -k3,3nr
)
for version in $nvm_versions; do
    tool_paths="$tool_paths:$HOME/.nvm/versions/node/v$version/bin"
done
for bin in /opt/homebrew/bin /usr/local/bin; do
    [ ! -d "$bin" ] || tool_paths="$tool_paths:$bin"
done
find_timer() {
    command -v timeout || command -v gtimeout
}
timer=$(PATH="$PATH$tool_paths" find_timer)
bounded() {
    if [ -n "$timer" ]; then
        set -- "$timer" -s KILL "$@"
        if command -v setsid >/dev/null; then
            setsid -w "$@"
        else
            /usr/bin/perl -MPOSIX=setsid -e 'setsid() or exit 1; exec @ARGV; exit 127' "$@"
        fi
    else
        /usr/bin/perl -MPOSIX=setsid -e '
            $limit = shift;
            $pid = fork() // exit 1;
            if (!$pid) {
                setsid() or exit 1;
                exec @ARGV;
                exit 127;
            }
            $SIG{ALRM} = sub { kill 9, -$pid };
            alarm $limit;
            waitpid($pid, 0);
            exit(($? & 127) ? 124 : ($? >> 8));
        ' "$@"
    fi
}
env_filter='BEGIN {
    n = split("PATH http_proxy https_proxy HTTP_PROXY HTTPS_PROXY no_proxy NO_PROXY all_proxy ALL_PROXY", keys)
    for (i = 1; i <= n; i++) {
        key = keys[i]
        value = ENVIRON[key]
        if (value != "" && value !~ /[[:cntrl:]]/) printf "TRP_ENV:%s=%s\n", key, value
    }
}'
exec 3>"$scratch/env"
exec 4<"$scratch/env"
rm "$scratch/env"
user_shell=${SHELL:-/bin/bash}
snapshot="exec /usr/bin/awk '$env_filter' >&3"
case ${user_shell##*/} in
    bash|zsh)
        snapshot="for cli in claude codex agy; do
            if typeset -f \"\$cli\" >/dev/null 2>&1; then printf 'TRP_FUNCTION:%s\n' \"\$cli\" >&3; fi
        done
        $snapshot" ;;
esac
shell_paths=
load_shell_env() {
    bounded 3 "$user_shell" "$1" "$snapshot" </dev/null >/dev/null 2>&1
    while IFS= read -r entry; do
        case $entry in
            TRP_FUNCTION:claude|TRP_FUNCTION:codex|TRP_FUNCTION:agy)
                mode_file="$scratch/${entry#TRP_FUNCTION:}.mode"
                [ -f "$mode_file" ] || printf '%s\n' "$1" >"$mode_file" ;;
            TRP_ENV:PATH=*) [ "${entry#*=}" = "$PATH" ] || shell_paths="${entry#*=}:$shell_paths" ;;
            TRP_ENV:http_proxy=*|TRP_ENV:https_proxy=*|TRP_ENV:HTTP_PROXY=*|TRP_ENV:HTTPS_PROXY=*|TRP_ENV:no_proxy=*|TRP_ENV:NO_PROXY=*|TRP_ENV:all_proxy=*|TRP_ENV:ALL_PROXY=*)
                export "${entry#TRP_ENV:}" ;;
        esac
    done <&4
}
load_shell_env -lic
if [ "${user_shell##*/}" = bash ] && [ -r "$HOME/.bashrc" ]; then
    load_shell_env -ic
fi
exec 3>&- 4<&-
PATH=$(printf '%s\n' "$shell_paths:$HOME/.local/bin:$PATH$tool_paths" | awk -F: '{
    for (i = 1; i <= NF; i++) {
        dir = $i
        if (!length(dir) || seen[dir]++) continue
        if (dir ~ /^\/(usr\/(local\/)?)?s?bin\/?$/) system_dirs = system_dirs ":" dir
        else user_dirs = user_dirs ":" dir
    }
} END { print substr(user_dirs system_dirs, 2) }')
export PATH
timer=$(find_timer)
cli_available() {
    [ -f "$scratch/$1.mode" ] || command -v "$1" >/dev/null 2>&1
}
run_cli() (
    limit=$1
    shift
    cli_cmd=$1
    case $cli_cmd in
        claude) export DISABLE_AUTOUPDATER=1 ;;
        codex) shift; set -- codex -c check_for_update_on_startup=false "$@" ;;
        agy) export AGY_CLI_DISABLE_AUTO_UPDATE=true ;;
    esac
    if [ -f "$scratch/$cli_cmd.mode" ]; then
        IFS= read -r mode <"$scratch/$cli_cmd.mode"
        exec 3>"$scratch/$cli_cmd.out" 4>"$scratch/$cli_cmd.err"
        exec 5<"$scratch/$cli_cmd.out" 6<"$scratch/$cli_cmd.err"
        rm "$scratch/$cli_cmd.out" "$scratch/$cli_cmd.err"
        bounded "$limit" "$user_shell" "$mode" "set +m; export PATH=\"\$1\"; shift; \"\$@\" >&3 2>&4 3>&- 4>&-" \
            trp "$PATH" "$@" 5<&- 6<&- </dev/null >/dev/null 2>&1
        result=$?
        cat <&5
        cat <&6 >&2
        exit "$result"
    else
        bounded "$limit" "$@" </dev/null
    fi
)
version() {
    v=
    if ! cli_available "$1"; then return; fi
    version_output=$(run_cli 5 "$1" --version 2>/dev/null) || return
    if [ -f "$scratch/$1.mode" ]; then
        v=$(printf '%s\n' "$version_output" | awk '
            { sub(/\r$/, "") }
            NF { reported = "unknown" }
            {
                for (i = 1; i <= NF; i++) {
                    if ($i ~ /^v?[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?(\+[A-Za-z0-9.-]+)?$/) {
                        reported = $i
                        exit
                    }
                }
            }
            END { print reported }
        ')
    else
        v=$(printf '%s\n' "$version_output" | head -1 | tr -d '\r' | tr '\t' ' ')
    fi
}
codex_home=${CODEX_HOME:-$HOME/.codex}
valid_codex_profile() {
    case $1 in
        ''|-*|*[!a-zA-Z0-9_-]*) return 1 ;;
    esac
    [ "${#1}" -le 64 ]
}
codex_profiles() {
    for file in "$codex_home"/*.config.toml; do
        [ -f "$file" ] && [ -r "$file" ] || continue
        name=${file##*/}
        name=${name%.config.toml}
        valid_codex_profile "$name" && printf '%s\n' "$name"
    done | sort -u
}
codex_settings() {
    [ -f "$1" ] && [ -r "$1" ] || return
    awk '
        /^[[:space:]]*\[/ { exit }
        /^[[:space:]]*(model|model_reasoning_effort)[[:space:]]*=/ {
            key = $0
            sub(/[[:space:]]*=.*/, "", key)
            sub(/^[[:space:]]*/, "", key)
            sub(/^[^=]*=[[:space:]]*/, "")
            sub(/[[:space:]]*\043.*/, "")
            sub(/[[:space:]]+$/, "")
            if ($0 ~ /^".*"$/ || $0 ~ /^\047.*\047$/) $0 = substr($0, 2, length($0) - 2)
            if (key == "model" && $0 ~ /^[A-Za-z0-9][A-Za-z0-9._:@\/-]*$/ && length($0) <= 128) model = $0
            if (key == "model_reasoning_effort" && $0 ~ /^[A-Za-z0-9_-]+$/ && length($0) <= 32) effort = $0
        }
        END { printf "%s|%s\n", model, effort }
    ' 2>/dev/null <"$1"
}
codex_models() {
    {
        codex_settings "$codex_home/config.toml" || printf '\n'
        for name in $profiles; do
            codex_settings "$codex_home/$name.config.toml"
        done
        printf '%s\n' gpt-5.4 gpt-5.3-codex gpt-5.2-codex o3
    } | awk -F '|' '
        BEGIN { defaults = "low,medium,high,xhigh,max,ultra" }
        NR == 1 && $2 != "" && !index("," defaults ",", "," $2 ",") { defaults = defaults "," $2 }
        $1 != "" {
            if (!($1 in levels)) {
                models[++count] = $1
                levels[$1] = defaults
            }
            if ($2 != "" && !index("," levels[$1] ",", "," $2 ",")) levels[$1] = levels[$1] "," $2
        }
        END {
            for (i = 1; i <= count; i++) {
                printf "%s%s|%s", (i == 1 ? "" : ";"), models[i], levels[models[i]]
            }
        }
    '
}
probe_cli() {
    cli=$1
    version "$cli"
    login=unknown
    models=
    if [ -n "$v" ]; then
        case $cli in
            claude)
                status=$(run_cli 8 claude auth status 2>/dev/null)
                case $? in 124|137) status= ;; esac
                case $(printf '%s' "$status" | tr -d '[:space:]') in
                    *'"loggedIn":true'*)
                        login=loggedIn
                        models="claude-opus-4-6|medium,high,max;claude-sonnet-4-6|medium,high,max;claude-haiku-4-5|medium,high,max" ;;
                    *'"loggedIn":false'*) login=loggedOut ;;
                esac ;;
            codex)
                status=$(run_cli 8 codex login status 2>&1)
                login_rc=$?
                case $login_rc in 124|137) status= ;; esac
                case $status in
                    *'Logged in'*) if [ "$login_rc" = 0 ]; then login=loggedIn; fi ;;
                    *'Not logged in'*) login=loggedOut ;;
                esac ;;
            agy)
                agy_capture=$(
                    {
                        {
                            {
                                run_cli 15 agy models </dev/null
                                printf 'R\t%d\n' "$?" >&4
                            } 2>&1 1>&3 | awk '{ printf "E\t%s\n", $0 }' >&4
                        } 3>&1 | tr '\r' '\n' | awk '{ printf "O\t%s\n", $0 }' >&4
                    } 4>&1
                )
                agy_rc=$(printf '%s\n' "$agy_capture" | awk -F '\t' '$1 == "R" { rc = $2 } END { print rc }')
                if [ "$agy_rc" = "0" ]; then
                    agy_out=$(printf '%s\n' "$agy_capture" | awk 'substr($0, 1, 2) == "O\t" { print substr($0, 3) }')
                    if [ -n "$agy_out" ]; then
                        login=loggedIn
                        models=$({
                            printf '%s\n' "$version_output" | tr '\r' '\n' | awk '{ print "V\t" $0 }'
                            printf '%s\n' "$agy_capture"
                        } | awk '
                            /^V\t/ { version_lines[substr($0, 3)] = 1; next }
                            !/^O\t/ { next }
                            { $0 = substr($0, 3); if ($0 in version_lines) next }
                            /^[[:space:]]*$/ { next }
                            /^[[:space:]]*[-=]+([[:space:]]+[-=]+)*[[:space:]]*$/ { next }
                            {
                                low = tolower($0)
                                low1 = tolower($1)
                                if (low ~ /^[[:space:]]*((fetching|loading|available)([[:space:].]|$)|(warning|error|models?):([[:space:]]|$))/) next
                                if ((low1 == "model" || low1 == "id" || low1 == "name") && NF >= 2) {
                                    header = 1
                                    table_count = 0
                                    next
                                }
                                id = $1
                                if (id !~ /^[A-Za-z0-9][A-Za-z0-9._:@\/-]*$/ || length(id) > 128 || index(id, "://")) next
                                if ($0 ~ /^[ ]*[^[:space:]]+[ ]*\t[[:blank:]]*[^[:space:]]/ ||
                                    (header && $0 ~ /^[ ]*[^[:space:]]+  +[^[:space:]]/)) table[++table_count] = id
                                else if (NF == 1 && id !~ /^[^\/]+:[0-9]+(\/.*)?$/) plain[++plain_count] = id
                            }
                            END {
                                tabular = header || table_count
                                count = tabular ? table_count : plain_count
                                for (i = 1; i <= count; i++) {
                                    id = tabular ? table[i] : plain[i]
                                    if (!seen[id]++) out = (out == "" ? id : out ";" id)
                                }
                                printf "%s", out
                            }
                        ')
                    fi
                elif [ "$agy_rc" != 124 ] && [ "$agy_rc" != 137 ]; then
                    case $agy_capture in
                        *'not logged in'*|*'login required'*|*'not authenticated'*|*'Unauthenticated'*) login=loggedOut ;;
                    esac
                fi ;;
        esac
    fi
}

control_trp=
if [ "$0" = trp-control ]; then
    control_trp=$1
    shift
fi
if [ "$#" -eq 2 ] || [ "$#" -eq 3 ]; then
    cli=$1
    model=$2
    profile=${3:-}
    if ! cli_available "$cli"; then
        printf 'FAIL\t%s not installed\n' "$cli"
        exit 0
    fi
    if [ "$cli" = codex ] && [ -n "$profile" ]; then
        cfg="$codex_home/$profile.config.toml"
        if ! valid_codex_profile "$profile" || [ ! -f "$cfg" ] || [ ! -r "$cfg" ]; then
            printf 'FAIL\tcodex profile %s not found\n' "$profile"
            exit 0
        fi
    fi
    probe_cli "$cli"
    if [ -z "$v" ]; then
        printf 'FAIL\t%s version check failed\n' "$cli"
    elif [ "$login" = loggedOut ]; then
        printf 'FAIL\t%s is not logged in\n' "$cli"
    elif [ "$cli" = agy ]; then
        if [ "$agy_rc" != 0 ]; then
            printf 'FAIL\tagy models check failed\n'
        else
            case ";$models;" in
                *";$model;"*) printf 'OK\tagy %s model %s available\n' "$v" "$model" ;;
                *) printf 'FAIL\tmodel %s not found in agy models\n' "$model" ;;
            esac
        fi
    elif [ "$login" = loggedIn ] && [ "$cli" = codex ] && [ -n "$profile" ]; then
        if run_cli 8 codex -p "$profile" mcp list >/dev/null 2>&1; then
            printf 'OK\tcodex %s ready (profile: %s)\n' "$v" "$profile"
        else
            printf 'FAIL\tcodex profile %s failed to load\n' "$profile"
        fi
    elif [ "$login" = loggedIn ]; then
        printf 'OK\t%s %s ready\n' "$cli" "$v"
    else
        printf 'FAIL\t%s login status unknown\n' "$cli"
    fi
    exit 0
fi

for cli in claude codex agy; do
    (
        probe_cli "$cli"
        if [ "$cli" = codex ]; then
            profiles=
            if [ -n "$v" ]; then
                profiles=$(codex_profiles)
                if [ "$login" = loggedIn ]; then models=$(codex_models); fi
            fi
            printf '%s\t%s\t%s\t%s\t%s\n' "$cli" "$v" "$login" "$models" "$(printf '%s' "$profiles" | tr '\n' ',')"
        else
            printf '%s\t%s\t%s\t%s\n' "$cli" "$v" "$login" "$models"
        fi
    ) >"$scratch/$cli" &
done
core=herdr-core
command -v "$core" >/dev/null 2>&1 || core="$HOME/.local/bin/herdr-core"
version "$core"
printf 'hc\t%s\n' "$v"
trp=trp
[ ! -x "$HOME/.local/bin/trp" ] || trp="$HOME/.local/bin/trp"
[ ! -x "$control_trp" ] || trp="$control_trp"
version "$trp"
printf 'trp\t%s\n' "$v"
wait
cat "$scratch/claude" "$scratch/codex" "$scratch/agy"
