import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


package = Path(sys.argv[1]).resolve()
version = subprocess.check_output(
    ["dpkg-deb", "-f", str(package), "Version"], text=True
).strip()
with tempfile.TemporaryDirectory(prefix="quota-upgrade-smoke-") as directory:
    root = Path(directory)
    extracted = root / "package"
    subprocess.run(["dpkg-deb", "-x", str(package), str(extracted)], check=True)
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    cache = root / "quota" / "cache"
    cache.mkdir(parents=True)
    (cache / "last-version").write_text("0.0.0")
    environment = dict(os.environ)
    environment.pop("WAYLAND_DISPLAY", None)
    environment.update(
        HOME=str(root),
        XDG_CONFIG_HOME=str(root / "config"),
        XDG_CACHE_HOME=str(root / "cache"),
        XDG_DATA_HOME=str(root / "data"),
        XDG_STATE_HOME=str(root / "state"),
        XDG_RUNTIME_DIR=str(runtime),
        USAGE_CONTROL_HOME=str(root / "quota"),
        GDK_BACKEND="x11",
        RUST_BACKTRACE="1",
        RUST_LOG="info",
    )
    with (root / "output.log").open("w+") as output:
        process = subprocess.Popen(
            [str(extracted / "usr/bin/quota-control")],
            env=environment,
            stdout=output,
            stderr=subprocess.STDOUT,
        )
        try:
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    output.seek(0)
                    raise RuntimeError(f"Upgrade launch exited ({process.returncode}):\n{output.read()}")
                time.sleep(0.2)
            logs = "\n".join(path.read_text() for path in (root / "quota/logs").glob("*.log"))
            assert f"updated from 0.0.0 to {version}" in logs, f"Upgrade notification was not exercised:\n{logs}"
            assert "self-update enabled (deb)" in logs, f"The packaged updater was not enabled:\n{logs}"
            assert (cache / "last-version").read_text() == version
            output.seek(0)
            assert "panicked at" not in output.read(), "The upgrade launch panicked"
            print(f"Packaged upgrade to {version} stayed running after its notification")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
