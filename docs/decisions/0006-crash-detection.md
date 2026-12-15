# 0006 — Detecting a backend that dies while the inspector is attached

**Context.** With an inspector session attached (as `--inspect-brk` requires), Node does not exit when the app crashes or calls `process.exit`: it prints "Waiting for the debugger to disconnect..." and stays alive. A process check alone therefore never sees the crash.

**Decision.** The Node collector sends `NodeRuntime.notifyWhenWaitingForDisconnect { enabled: true }` at start-up and treats `NodeRuntime.waitingForDisconnect` as "the backend died" (falling back to `Runtime.executionContextDestroyed` on runtimes without that method). Coverage can still be read in that state, so the crashing test keeps what it ran. On restart the collector closes the WebSocket, which lets Node exit, then kills the process tree.

The gateway also reports requests that never got a response: a request still in flight when the window closes, or cancelled because the browser went away, is recorded with status `0`. A request that finishes after its window closed is counted as a warning and never credited to the next test.

**Consequences.** A crash marks the current test `infra_error` with the last 50 lines of the backend log, restarts the backend once, and exits the run with code 5. A second crash stops that worker; remaining tests are recorded as `infra_error` ("not run"), unless other workers are still running in spawn mode, which take them ([parallel stacks](../configuration.md#parallel-stacks-fixture-mode-and-repeats)).
