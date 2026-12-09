"""One Jupyter kernel for Momo, in the interpreter that runs this script.

Adapted from Orca's resources/notebook/kernel-bridge.py (MIT, Copyright (c) 2026 Lovecast Inc.).

Protocol: one JSON object per line. Momo writes {"op": "execute", "run": n, "code": ...} and
{"op": "interrupt"} to stdin; this writes {"type": ...} frames to stdout, each output and the
"done" of a run carrying its "run". Closing stdin shuts the kernel down, so the kernel never
outlives Momo; when the kernel dies this process exits, and that exit is the one death signal.
"""

import sys

# `-c` puts the notebook's folder (the working directory) first on the path: a `json.py` or `queue.py` beside the
# notebook would replace the modules below. The kernel itself still finds the folder's modules, as Jupyter's does.
sys.path[:] = [entry for entry in sys.path if entry not in ("", ".")]

import json  # noqa: E402
import os  # noqa: E402
import queue  # noqa: E402
import threading  # noqa: E402
import time  # noqa: E402

# Frames own the real stdout; anything else writing to fd 1 (imports, C code) lands on stderr.
_frames = os.fdopen(os.dup(1), "wb", buffering=0)
os.dup2(2, 1)
sys.stdout = sys.stderr
_frames_lock = threading.Lock()

OUTPUT_TYPES = {
    "stream",
    "display_data",
    "execute_result",
    "update_display_data",
    "clear_output",
    "error",
}


def send(frame):
    line = (json.dumps(frame) + "\n").encode("utf-8")
    with _frames_lock:
        _frames.write(line)


try:
    import ipykernel  # noqa: F401
    from jupyter_client.kernelspec import KernelSpec
    from jupyter_client.manager import KernelManager
except ImportError:
    send({"type": "missing", "python": sys.executable})
    sys.exit(0)


def execute_all(client, runs):
    while True:
        run, code = runs.get()

        def forward(msg, run=run):
            if msg["header"]["msg_type"] in OUTPUT_TYPES:
                send({"type": msg["header"]["msg_type"], "run": run, "content": msg["content"]})

        # allow_stdin=False: input() raises a clear error instead of reading Momo's command pipe.
        reply = client.execute_interactive(code, allow_stdin=False, output_hook=forward)
        content = reply["content"]
        send(
            {
                "type": "done",
                "run": run,
                "status": content.get("status"),
                "execution_count": content.get("execution_count"),
            }
        )


def exit_when_dead(manager):
    while manager.is_alive():
        time.sleep(0.5)
    # Exit even if cleanup fails (cleanup_resources is missing before jupyter_client 6.1.5).
    try:
        manager.cleanup_resources()
    finally:
        os._exit(1)


def main():
    manager = KernelManager()
    # A user-level "python3" kernelspec may point at another interpreter; run this one.
    manager._kernel_spec = KernelSpec(
        argv=[sys.executable, "-m", "ipykernel_launcher", "-f", "{connection_file}"],
        display_name="Python",
        language="python",
    )
    manager.start_kernel()
    client = manager.client()
    client.start_channels()
    try:
        client.wait_for_ready(timeout=60)
    except RuntimeError:
        manager.shutdown_kernel(now=True)
        sys.exit(1)
    # The kernel read its connection file when it started and the client holds it in memory. The file is the key to
    # the kernel's sockets, and a bridge killed with the app (the core's job or process group) cleans nothing up, so it
    # goes now instead of staying in the temp folder.
    try:
        os.remove(manager.connection_file)
    except OSError:
        pass

    runs = queue.Queue()
    threading.Thread(target=execute_all, args=(client, runs), daemon=True).start()
    threading.Thread(target=exit_when_dead, args=(manager,), daemon=True).start()
    send({"type": "ready", "python": sys.executable})

    for line in sys.stdin.buffer:
        try:
            command = json.loads(line)
        except ValueError:
            continue
        if command.get("op") == "execute":
            runs.put((command.get("run"), command.get("code", "")))
        elif command.get("op") == "interrupt":
            manager.interrupt_kernel()
    manager.shutdown_kernel(now=True)
    os._exit(0)


main()
