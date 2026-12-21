# Security policy

## Report a vulnerability privately

Please do not post a suspected vulnerability, exploit, or sensitive logs in a public issue or pull request. Use [Report a vulnerability](https://github.com/CuddlerAI/troupe/security/advisories/new) under **Security > Advisories** to send a private report through GitHub. See [GitHub's advisory guide](https://docs.github.com/en/code-security/concepts/vulnerability-reporting-and-management/repository-security-advisories). If the private form is unavailable, ask the maintainers for a private reporting channel without disclosing details.

Include the affected version, operating system, component, required permissions, steps to reproduce, and impact. Use test accounts and redact tokens, SSH keys, session transcripts, and private paths. Tell us if you have a proposed fix.

## Trust boundaries

- Troupe launches coding agents as local CLI processes on the selected Machine. The CLI handles provider authentication and network requests. Troupe does not require a model API key or call a model API directly.
- Treat each Machine, its SSH account, and its installed CLIs as trusted. A terminal can access files, environment variables, and tools available to its operating system user. Separate working directories do not isolate user permissions.
- Keep credentials in the CLI's local credential store or protected files on the Machine that needs them. Avoid putting secrets in task descriptions, handbooks, logs, or commits.
- Protect access to the control plane and its backups. Conversation history, terminal output, and attachments may contain sensitive information. Review Project commands and plugins before enabling them.
