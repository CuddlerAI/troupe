# hc doc messages

Every Pane and Manager Session has a control-plane-wide unique short ID matching `[a-z2-7]{1,8}`. Call `trp::channels::allocate` in the transaction that creates the domain record and store the result in `Pane.short_id` or `Session.manager_short_id`. Each launch, resume or Handoff calls `launch` in a transaction. After commit, pass the returned `TROUPE_PANE` and `TROUPE_TOKEN` to the CLI process. Route by the Machine name registered in local hc or `None` for local execution. Call `remove` in the deletion transaction. The control plane keeps pending routes and sets all three docs to null when the Machine becomes reachable.

| Name | Writer | Contents |
|---|---|---|
| `trp.<short-id>.h` | CLI | `hook` or `statusline` with filtered fields in data |
| `trp.<short-id>.c` | trp | `request` with method name `method` and contract parameters `input` in data |
| `trp.<short-id>.r` | Control plane | `reply` with `result` or `error` in data |

## Windows and generations

Each doc holds a JSON array of at most 20 entries in ascending sequence order. Entries contain `seq`, `token`, `kind` and `data`. Requests and replies share a `requestId` and a `slot` from 0 to 19. Each caller holds a process lock on its slot until exit. When the window fills, evict older entries for reused slots first. Preserve pending requests even after 20 consecutive queries by other callers.

The token combines a monotonically increasing launch generation and 128 random bits. Before each compare-and-swap, writers check the generation in the doc so old processes cannot displace newer entries. During cleanup the Machine first persists the highest retired generation for the short ID and then sets the three old docs to null with version checks. After a Handoff returns a Pane to its original Machine, a newer generation can write directly to cleared docs. Late old tokens remain invalid. Retried cleanup preserves newer writes. The control plane still verifies the Machine route and complete current token.

Reports over 32 KiB use `data: "New content"` and a random `bodyRef`. The control plane runs a one-shot `trp read-hook` via hc on the target Machine to fetch the body in chunks with an independent timeout per hc call. Retirement removes the body files.

## Transcript reads

Manager hooks supply `transcript_path` for claude and codex or `transcriptPath` for agy. After accepting the report the control plane runs `trp transcript read <path> --from <offset> --max <bytes>` via hc on that Machine. It reads raw bytes from the saved offset. Missing files produce empty output.

Each command accepts up to 8 MiB. Start at 1 MiB. On hc timeout or `truncated: true` discard the output and halve the request down to 64 KiB. Double the size back toward 1 MiB after a fast full read. Assemble long lines in memory across reads. Hold any partial line after the last newline for the next read. Skip and log a line once it reaches 8 MiB.

Poll every 250 ms for one second after each hook carrying a path to catch delayed writes. For a turn-ending hook with reply text, wait for that text to enter history for up to four additional reads before returning the Session to ready. Hooks and transcript reads share a queue separate from Manager `trp` commands. Retry failed reads with exponential backoff from 250 ms to 30 seconds.

## Commands and delivery

`trp version` sends `control.info` and prints the same version data as the client, excluding `controlMachineId`. After writing a command, subscribe to the local reply name, reread it once and wait for matching request ID events for up to 30 seconds. Each Pane or Manager Session allows 20 waiters. The operating system releases slots on process exit. `trp --version` prints the local binary version.

The control plane reuses the last confirmed window and version for replies. On conflict or `unavailable` it rereads the window and checks for a reply matching the same token and request ID. Reconnection and hc `missed` notices trigger reads of registered routes. Retained entries are consumed using persisted sequence numbers.

The Manager sends `agent.prompt`, `pane.fail`, `pane.ok`, `pane.answer`, `worktree.deliver`, `worktree.archive`, `worktree.abandon` and `session.wait` through its command doc. `trp deliver` resolves relative paths against the current directory, removes `.` and `..` segments, writes `input.files` and prints the Worktree ID on success. `trp archive` sends `worktree.archive` with `input` set to `{}`. The control plane registers background archival of the Worktree bound to this Manager's Session regardless of hosting authorization and returns the Worktree ID immediately. Role Panes cannot invoke either operation.

Roles send `agent.report` through their own docs. The control plane verifies callers by doc route and resolves Role names within the Manager's Session. Dispatch returns a dispatch ID. Reporting, verifying a dispatch and answering on behalf of a Role return null on success. `trp pane ok <agent> --dispatch <id>` records acceptance and clears the Pane's consecutive failure count for this dispatch at the current level. Use the full result path from the assignment. `trp report --file` normalizes relative paths like `trp deliver` and sets `input.file`. Cross-Machine reports give the Manager a path on its own Machine. The conversation shows a `forwarded` entry with `<troupe from="role-name">`.

`trp pane answer <agent> <option>` accepts one or more hc key names joined in order by spaces in `option`, such as `enter`, `y` or `2 enter`. The control plane reads the Role terminal and sends those exact keys via `terminal.keys` only if the root or a child record is blocked. It never appends Enter. A request ID can send keys at most once. Replaying confirmed delivery returns null and uncertain delivery returns an error. The latest Pane status change identifies the prompt. Reject another answer within three seconds of sending keys if the Role state is unchanged, without sending keys or recording an answer. If the prompt remains after three seconds the Manager can answer again. Append `managerAnswered` with the original prompt, option and target Pane to the Manager conversation. Explicit hc rejection creates no record. Uncertain delivery creates a record and returns an error.

When changes arrive, the control plane first signals readiness on the reply doc. A running `trp wait` sends `session.claim` through the same slot with the original wait request ID to claim the event list. Unclaimed changes remain in the notification queue after ten seconds. Replay the same request to reread a claim. This preserves later notifications if the user cancels a wait with Ctrl-C.

`trp worktree abandon` starts abandonment with empty parameters. After receiving and completing a request to close PRs manually, send `{"prsClosed":true}` with `--prs-closed`. Repeated starts return current progress.

## WorkItems and dispatch attribution

The Manager can register parallel WorkItems in a draft or executing Session. The control plane identifies the Manager and Session by command doc Machine, short ID and current token. Calls from Role Panes fail identity validation.

| CLI | hc doc method and fields |
|---|---|
| `trp item create ID --op OP --title TEXT [--url HTTPS_URL]` | `item.create` creates a subtask in `planned` at version 1 |
| `trp item upsert ID --op OP [--title TEXT] [--url HTTPS_URL]` | `item.upsert` creates or updates only supplied fields on existing items |
| `trp item update ID --op OP [--title TEXT] [--description TEXT] [--state STATE]` | `item.update` requires an existing subtask and at least one change |
| `trp item link ID --op OP --url HTTPS_URL [--kind KIND] [--provider NAME] [--external-id REF] [--label TEXT]` | `item.link` writes `link: {kind, provider, externalId, label, url}` keyed by provider, external ID and kind |
| `trp item close ID --op OP` | `item.close` sets the state to `done` |

Each `input` includes `itemId` and `operationId`. Pass `expectedVersion` with `--expected-version N`, optionally 0 on creation. Use a fresh operation ID per change. Retrying the same method, item and operation ID in a Session returns the original WorkItem JSON including its version. Read the current version before resolving conflicts. Creation and updates support `title`, `description` and `state`. States are `planned`, `inProgress`, `blocked` and `done`. Link kinds are `ticket`, `pr`, `report` and `doc`. The control plane validates HTTPS links and rejects embedded credentials, loopback, link-local and unspecified addresses. The configured repository and tracker constrain PRs and tickets respectively.

`item.create`, `item.upsert` and `item.link` share the same `link` object. Only `url` is required. Override `kind`, `provider`, `externalId` and `label` with `--kind`, `--provider`, `--external-id` and `--label`. Provider defaults to hostname. GitHub PRs and GitLab MRs default to `pr` with an ID such as `#7` and labels such as `PR #7` or `MR #7`. Linear issues and Jira browse links default to `ticket` and prefer the issue key as ID and label. Links matching the origin and complete path prefix of `trackerUrl` also default to `ticket`. With a repository's `/issues` configured, its code pages default to `doc`. Explicit `--kind ticket` checks only tracker origin. Other URLs default to `doc` using the final path segment or hostname. See `trp item --help` or subcommand `-h`.

If creation or upsert leaves an item without a ticket link, the control plane tries to infer one from the Project's `trackerUrl` and item ID. Linear workspaces and Jira `/browse` accept keys like `ENG-101` with a positive numeric part and normalize them to uppercase. Preserve the deployment prefix before `/browse`. Infer Jira from `/projects/KEY` only for hosts ending in `.atlassian.net` or paths containing `/jira/` before the prefix. GitHub and GitLab `/issues` accept positive integers optionally prefixed with `#`. Skip inference on missing configuration or format mismatch. The write and link share one version and one event.

`agent.prompt` input retains `agent`, `text` and `review` and accepts optional `item`, `afterDispatch` and `summary` via `--item`, `--after-dispatch` and `--summary`. The response and the Role message share `dispatch:<id>`. A predecessor must belong to this Session and have been returned for rework. Rework inherits the item if omitted. Confirmed delivery moves a linked `planned` item to `inProgress`. A review linked to a specific item must match the configured repository. Confirming delivery adds the repository PR link in the same transaction. Preserve uncertain dispatch and answer records and reuse them on replay.

Roles send `agent.report` with `trp report RESULT [--file PATH] [--dispatch ID]`. An explicit `dispatch` must match this Session and Pane, have confirmed or uncertain delivery and remain unreported and unreturned. Invalid IDs produce a parameter error. Without an ID first try to identify a unique pending dispatch by verified file, then by Pane. For multiple candidates forward the original report and retain the IDs for Manager verification. Without candidates record only Session activity. Extract HTTPS PR or MR links for the configured repository from `result` only for an exact match with a linked subtask. New links and reports share a `reported` event with the updated item in `itemAfter`. Handoff notes follow the existing Handoff flow.
