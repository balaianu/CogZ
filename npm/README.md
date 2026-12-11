# @balaianu/cogz

Binary launcher for [CogZ](https://github.com/balaianu/CogZ) — local-first
engineering cognition for AI coding agents. Installs the correct prebuilt
binary for your platform (linux x64/arm64, macOS arm64, windows x64) via
optional dependencies. No postinstall scripts, no runtime downloads.

## Quick start

```sh
cd your-project
npx @balaianu/cogz init --configure auto
npx @balaianu/cogz index
```

`init` creates `.cogz/` in your repository; `--configure auto` detects
installed agents (Claude Code, Cursor, Codex, Gemini, Copilot, Devin) and
wires both the MCP server and the lifecycle hooks — the hooks are what
make the system observe your sessions rather than just answer searches.
`index` scans the codebase and builds the local knowledge base.

## Use as an MCP server

Point any MCP client at:

```json
{
  "command": "npx",
  "args": ["-y", "@balaianu/cogz", "mcp-stdio"]
}
```

## Notes

- Everything is local: no cloud, no telemetry. The ONNX embedding models
  download once from HuggingFace on first index (opt out with
  `cogz index --no-download` for FTS-only mode).
- For heavy hook usage, the native installer avoids the node startup cost
  on every event:
  `curl -fsSL https://raw.githubusercontent.com/balaianu/CogZ/master/install.sh | bash`
- Full documentation: <https://github.com/balaianu/CogZ#readme>
