#!/usr/bin/env python3
"""Live KVM verification of Linux QEMU seccomp + Landlock confinement.

Requires Linux x86-64 with /dev/kvm, qemu-system-x86_64, qemu-img and a Landlock-enabled kernel.
Usage: python3 scripts/smoke-landlock.py path/to/boxcraft-cli [--skip-no-kvm]
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def qmp_call(sock_path: Path, cmd: dict) -> dict:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(5)
        sock.connect(str(sock_path))
        stream = sock.makefile("rwb", buffering=0)
        greeting = json.loads(stream.readline())
        assert "QMP" in greeting, greeting
        stream.write(b'{"execute":"qmp_capabilities"}\n')
        caps = json.loads(stream.readline())
        assert "return" in caps, caps
        stream.write((json.dumps(cmd) + "\n").encode())
        while True:
            msg = json.loads(stream.readline())
            if "return" in msg or "error" in msg:
                return msg


def assert_denied(resp: dict, label: str) -> None:
    desc = resp.get("error", {}).get("desc", "")
    assert "error" in resp and "Permission denied" in desc, f"{label}: expected Permission denied, got {resp}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--skip-no-kvm", action="store_true", help="On Linux, skip when /dev/kvm is absent.")
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    if not cli.is_file():
        raise RuntimeError(f"Expected a boxcraft-cli executable file: {cli}")
    if platform.system() != "Linux":
        raise RuntimeError("smoke-landlock.py runs on Linux hosts only.")
    if not Path("/dev/kvm").is_char_device():
        if args.skip_no_kvm:
            print("::warning::SKIPPED Landlock smoke test: no KVM device.")
            return 0
        raise RuntimeError("The Landlock smoke test needs /dev/kvm on Linux.")
    assert shutil.which("qemu-system-x86_64"), "The Landlock smoke test needs qemu-system-x86_64"

    env = os.environ.copy()
    env["BOXCRAFT_CONFIG_DIR"] = ""

    def run(*command: str, check: bool = True) -> subprocess.CompletedProcess:
        proc = subprocess.run([cli, *command], env=env, capture_output=True, text=True, timeout=60)
        if check and proc.returncode != 0:
            raise RuntimeError(f"boxcraft-cli {' '.join(command)} failed: {proc.stderr.strip()}")
        return proc

    def call(*command: str) -> dict:
        return json.loads(run(*command).stdout)

    host = call("host")
    qemu = host.get("qemu") or {}
    assert qemu.get("seccomp_sandbox") is True, f"Expected seccomp_sandbox=true: {host}"
    assert qemu.get("landlock_sandbox") is True, f"Expected landlock_sandbox=true: {host}"

    work = Path(tempfile.mkdtemp(prefix="boxcraft-smoke-landlock-")).resolve(strict=True)
    lib = work / "lab.json"
    secret_dir = work / "secret"
    ro_share = work / "ro-share"
    rw_share = work / "rw-share"
    for folder in (secret_dir, ro_share, rw_share):
        folder.mkdir()
    secret_file = secret_dir / "key.txt"
    secret_file.write_text("PRIVATE-KEY-MATERIAL\n")
    (ro_share / "readme.txt").write_text("shared-readonly\n")

    def wait_off(vid: str) -> bool:
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            try:
                if call("--library", str(lib), "status", vid).get("state") in ("off", "interrupted"):
                    return True
            except (OSError, subprocess.SubprocessError, ValueError, RuntimeError):
                return False
            time.sleep(0.2)
        return False

    def stop_and_confirm(vid: str) -> bool:
        try:
            proc = run("--library", str(lib), "power", vid, "off", "--confirm", check=False)
            if proc.returncode != 0:
                return wait_off(vid)
            return wait_off(vid)
        except (OSError, subprocess.SubprocessError):
            return False

    started: list[str] = []
    all_stopped = True
    try:
        vm_a = call(
            "--library", str(lib), "create", "ConfinedA",
            "--cpus", "1", "--memory-mib", "256", "--disk-gib", "1", "--firmware", "bios",
        )["id"]
        vm_b = call(
            "--library", str(lib), "create", "SiblingB",
            "--cpus", "1", "--memory-mib", "256", "--disk-gib", "1", "--firmware", "bios",
        )["id"]
        call("--library", str(lib), "disk", vm_a)
        call("--library", str(lib), "disk", vm_b)
        call(
            "--library", str(lib), "share", vm_a,
            "--folder", f"docs={ro_share}", "--folder", f"work:rw={rw_share}",
        )

        dir_a = work / "lab.json.machines" / vm_a
        dir_b = work / "lab.json.machines" / vm_b

        call("--library", str(lib), "start", vm_a)
        started.append(vm_a)
        pid = int((dir_a / "qemu.pid").read_text().strip())
        status_lines = Path(f"/proc/{pid}/status").read_text().splitlines()
        nnp = next(line for line in status_lines if line.startswith("NoNewPrivs:"))
        sec = next(line for line in status_lines if line.startswith("Seccomp:"))
        assert nnp.endswith("\t1"), nnp
        assert sec.endswith("\t2"), sec

        inside = dir_a / "inside.ppm"
        res_ok = qmp_call(dir_a / "commands", {"execute": "screendump", "arguments": {"filename": str(inside)}})
        assert "return" in res_ok and inside.is_file(), res_ok

        escape = secret_dir / "escape.ppm"
        assert_denied(
            qmp_call(dir_a / "commands", {"execute": "screendump", "arguments": {"filename": str(escape)}}),
            "write outside VM dir",
        )
        assert not escape.exists()

        assert_denied(
            qmp_call(
                dir_a / "commands",
                {
                    "execute": "blockdev-add",
                    "arguments": {
                        "driver": "file",
                        "node-name": "evil-sib",
                        "read-only": True,
                        "filename": str(dir_b / "disk.qcow2"),
                    },
                },
            ),
            "read sibling VM disk",
        )
        assert_denied(
            qmp_call(
                dir_a / "commands",
                {
                    "execute": "blockdev-add",
                    "arguments": {
                        "driver": "file",
                        "node-name": "evil-key",
                        "read-only": True,
                        "filename": str(secret_file),
                    },
                },
            ),
            "read secret file",
        )

        ro_read = qmp_call(
            dir_a / "commands",
            {
                "execute": "blockdev-add",
                "arguments": {
                    "driver": "file",
                    "node-name": "ro-ok",
                    "read-only": True,
                    "filename": str(ro_share / "readme.txt"),
                },
            },
        )
        assert "return" in ro_read, ro_read
        assert_denied(
            qmp_call(
                dir_a / "commands",
                {"execute": "screendump", "arguments": {"filename": str(ro_share / "blocked.ppm")}},
            ),
            "write to read-only share",
        )
        rw_write = qmp_call(
            dir_a / "commands",
            {"execute": "screendump", "arguments": {"filename": str(rw_share / "allowed.ppm")}},
        )
        assert "return" in rw_write and (rw_share / "allowed.ppm").is_file(), rw_write

        assert stop_and_confirm(vm_a), f"Could not confirm shutdown of {vm_a}"
        started.remove(vm_a)
        print("smoke-landlock: PASS (BIOS KVM + seccomp + Landlock VM/sibling/share barriers verified)")
        return 0
    finally:
        for vid in list(started):
            if not stop_and_confirm(vid):
                all_stopped = False
        if all_stopped:
            shutil.rmtree(work, ignore_errors=True)
        else:
            print(f"smoke-landlock: retained {work} because guest shutdown was not confirmed", file=sys.stderr)


if __name__ == "__main__":
    raise SystemExit(main())
