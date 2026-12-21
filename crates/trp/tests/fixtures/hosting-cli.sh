#!/bin/sh
set -eu
export PATH=/usr/bin:/bin
cd "$(dirname "$0")"
printf '%s\n' "$*" >> hosting-calls
[ ! -e logged-out ] || exit 4
case "$1 $2" in
    "run list") printf '%s\n' "${TMPDIR:-}" > received-tmpdir; cat runs.json ;;
    "pr list")
        case "$*" in
            *merged:\>*) if [ -e incremental.json ]; then cat incremental.json; exit; fi ;;
        esac
        cat merged.json ;;
    "api graphql")
        case "$*" in
            *timelineItems*) python3 - "$@" <<'PYGRAPH'
import json, re, subprocess, sys
from pathlib import Path

args = sys.argv[1:]
query = next(arg for arg in args if arg.startswith("query="))
result = {}
for number, size, cursor in re.findall(r'r(\d+):pullRequest\(number:\d+\)\{timelineItems\(first:(\d+)(?:,after:"(\d+)")?', query):
    source = Path(f"review-{number}.json")
    if not source.exists():
        result[f"r{number}"] = None
        continue
    pr = json.loads(source.read_text())
    rows = pr["comments"] + pr["reviews"]
    start, stop = int(cursor or 0), int(cursor or 0) + int(size)
    result[f"r{number}"] = {"timelineItems": {"nodes": rows[start:stop],
        "pageInfo": {"hasNextPage": len(rows) > stop, "endCursor": str(stop)}}}
data = json.dumps({"data": {"repository": result}})
subprocess.run(["jq", "-c", args[args.index("--jq") + 1]], input=data, text=True, check=True)
PYGRAPH
                ;;
            *) cat counts.json ;;
        esac ;;
    "api --hostname")
        if [ -n "${GITLAB_TOKEN:-}" ] && [ "$3" = gitlab.example.org ]; then
            touch leaked-token
            exit 2
        fi
        for endpoint do :; done
        case "$endpoint" in
            projects/acme%2Fsub%2Frepo/pipelines\?*) cat runs.json ;;
            projects/acme%2Fsub%2Frepo/pipelines/*) cat "run-${endpoint##*/}.json" ;;
            projects/acme%2Fsub%2Frepo/merge_requests\?state=opened*) printf 'HTTP/1.1 200 OK\r\nX-Total: 13\r\n\r\n[]\n' ;;
            projects/acme%2Fsub%2Frepo/merge_requests\?state=merged*) cat merged.json ;;
            projects/acme%2Fsub%2Frepo/merge_requests/*/approvals)
                id=${endpoint%/approvals}
                if [ -e "approval-${id##*/}.status" ]; then
                    printf 'HTTP/1.1 %s Response\r\n\r\n{}' "$(cat "approval-${id##*/}.status")"
                    exit 1
                fi
                case "$*" in *--include*) printf 'HTTP/1.1 200 OK\r\n\r\n' ;; esac
                cat "approval-${id##*/}.json" ;;
            projects/acme%2Fsub%2Frepo/merge_requests/*/notes\?*)
                id=${endpoint%/notes\?*}
                file="review-${id##*/}.json"
                python3 - "$file" "$endpoint" <<'PYDATA'
import json, sys
from urllib.parse import parse_qs, urlsplit

with open(sys.argv[1]) as fixture:
    rows = json.load(fixture)
params = parse_qs(urlsplit(sys.argv[2]).query)
size = int(params["per_page"][0])
offset = (int(params.get("page", ["1"])[0]) - 1) * size
print(json.dumps(rows[offset:offset + size]))
PYDATA
                ;;
            projects/acme%2Fsub%2Frepo/issues_statistics) printf '{"statistics":{"counts":{"opened":19}}}\n' ;;
            *) exit 2 ;;
        esac ;;
    *) exit 2 ;;
esac
