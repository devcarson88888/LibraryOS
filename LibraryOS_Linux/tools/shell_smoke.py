from pathlib import Path
import json
import shutil
import socket
import subprocess
import sys
import time

BUILD = Path(__file__).resolve().parent.parent / "build"
QEMU = BUILD / "tools/qemu/qemu-system-x86_64.exe"
OVMF_CODE = BUILD / "tools/ovmf/OVMF_CODE.fd"
OVMF_VARS = BUILD / "tools/ovmf/OVMF_VARS.fd"
DISK = BUILD / "LibraryOS.img"
VARS = BUILD / "shell-smoke-vars.fd"
SERIAL_PORT = 45531
QMP_PORT = 45532

shutil.copyfile(OVMF_VARS, VARS)
command = [
    str(QEMU), "-machine", "q35", "-m", "512M", "-cpu", "max", "-vga", "std",
    "-no-reboot", "-no-shutdown",
    "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF_CODE}",
    "-drive", f"if=pflash,format=raw,file={VARS}",
    "-display", "none",
    "-serial", f"tcp:127.0.0.1:{SERIAL_PORT},server=on,wait=off",
    "-qmp", f"tcp:127.0.0.1:{QMP_PORT},server=on,wait=off",
    "-drive", f"format=raw,file={DISK}",
]
process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def connect(port):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            return socket.create_connection(("127.0.0.1", port), timeout=2)
        except OSError:
            time.sleep(0.05)
    raise RuntimeError(f"port {port} did not open")


serial = None
qmp = None
qmp_reader = None
output = bytearray()


def qmp_execute(command_name, arguments=None):
    request = {"execute": command_name}
    if arguments is not None:
        request["arguments"] = arguments
    qmp.sendall(json.dumps(request).encode() + b"\n")
    while True:
        line = qmp_reader.readline()
        if not line:
            raise RuntimeError("QMP closed")
        response = json.loads(line)
        if "return" in response or "error" in response:
            if "error" in response:
                raise RuntimeError(response["error"])
            return response["return"]


def wait_for(marker, timeout=30, start=0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if marker in output[start:]:
            return
        try:
            chunk = serial.recv(4096)
        except socket.timeout:
            continue
        if not chunk:
            raise RuntimeError("serial closed")
        output.extend(chunk)
    raise RuntimeError(
        f"timeout waiting for {marker!r}: {bytes(output[start:])!r}"
    )


def send(data):
    serial.sendall(data)


def check(description, command, marker):
    start = len(output)
    send(command + b"\r")
    wait_for(marker, start=start)
    print(f"ok: {description}")


try:
    serial = connect(SERIAL_PORT)
    serial.settimeout(0.5)
    qmp = connect(QMP_PORT)
    qmp_reader = qmp.makefile("rb")
    qmp_reader.readline()
    qmp_execute("qmp_capabilities")

    wait_for(b"LibraryOS / > ", timeout=90)
    print("ok: live shell prompt")

    check("seq", b"seq 1 3", b"seq 1 3\r\n1\r\n2\r\n3")
    check("basename", b"basename /etc/os-release", b"basename /etc/os-release\r\nos-release")
    check("dirname", b"dirname /etc/os-release", b"dirname /etc/os-release\r\n/etc")
    check("hostname", b"hostname", b"hostname\r\nLibraryOS\r\n")
    check("id", b"id", b"id\r\nuid=0(root) gid=0(root) groups=0(root)")
    check("which", b"which ls", b"which ls\r\nls: shell builtin")

    start = len(output)
    send(b"sleep 1\r\necho smoke-sleep:$?\r")
    wait_for(b"smoke-sleep:0", start=start, timeout=60)
    print("ok: sleep (non-zero exercises the Stall boot service)")

    check("cat -n", b"cat -n /etc/os-release", b"     1\tNAME=")
    check(
        "head -N",
        b"head -2 /etc/os-release",
        b'head -2 /etc/os-release\r\nNAME="LibraryOS"\r\nID=libraryos',
    )
    check(
        "tail -N",
        b"tail -1 /etc/os-release",
        b'tail -1 /etc/os-release\r\nPRETTY_NAME="LibraryOS 0.1.0"',
    )
    check("ls -l", b"ls -l /etc", b"ls -l /etc\r\n-rw-r--r-- root root ")
    check("find", b"find / -type f", b"find / -type f\r\n/etc/os-release")

    start = len(output)
    send(b"nano /etc/os-release\r")
    time.sleep(2)
    send(b"\x18\x18")
    send(b"echo nano-status:$?\r")
    wait_for(b"nano-status:0", timeout=30, start=start)
    print("ok: nano opens and exits with Ctrl+X Ctrl+X")

    start = len(output)
    send(b"help\r")
    wait_for(b"sort / uniq / cut / find / sleep / nano", start=start)
    print("ok: help lists new commands")

    qmp_execute("quit")
    process.wait(timeout=15)
    print("smoke test passed")
except Exception as error:
    qmp_execute("quit")
    print(f"smoke test failed: {error}", file=sys.stderr)
    sys.exit(1)
finally:
    if serial is not None:
        serial.close()
    if qmp is not None:
        qmp.close()
