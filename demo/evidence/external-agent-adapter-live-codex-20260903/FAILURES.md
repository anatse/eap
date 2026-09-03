# Adapter failures found before the green Codex run

These are intentionally kept separate from the successful acceptance summary.

1. `external-agent-adapter-live-20260903` (`ac3743d0-31a3-45e2-9149-9daa31cce0ce`): Claude Code required `--verbose` with `--print --output-format stream-json`. Fixed by adding the flag.
2. `external-agent-adapter-live-r2-20260903` (`b4a1917e-b05e-44af-813a-db43b90ddfc2`): Claude Code was started with `--bare`; its own output reported `Not logged in` because bare mode disables OAuth/keychain authentication. Fixed by removing `--bare`.
3. `external-agent-adapter-live-r3-20260903` (`cd0b1377-a3eb-4ed9-bcc2-957495b5e0e8`): Claude connected to the configured MCP server but its `dontAsk` mode denied MCP calls. Fixed by allowing `ToolSearch`/platform tools, then replaced the direct remote HTTP path with the stdio bridge for reliable discovery.
4. `external-agent-adapter-live-r4-20260903` (`b183cf48-6718-4d16-9775-4645705d7447`): Claude's MCP server showed `connected`, but lazy discovery returned no platform tools and the model made no platform MCP call. The adapter now fails closed when a harness exits without a platform MCP call.
5. `external-agent-adapter-live-r5-20260903` (`028e1c29-6cb4-40da-bb3b-5d68751e8de8`) and `r6` (`8afeabd0-ab6a-400e-ae96-098cec796a13`): Claude still could not discover the remote platform catalogue. This confirmed the need for the stdio bridge rather than another prompt-only workaround.
6. The first Kubernetes validation of the demo branch returned `fatal: the remote end hung up unexpectedly` twice. The live adapter smoke does not depend on that validation job; this remains an infrastructure validation issue to investigate separately.

The first successful external MCP proof is documented in `SUMMARY.md` and was
run by Codex through `mcp_stdio_bridge.py`.
