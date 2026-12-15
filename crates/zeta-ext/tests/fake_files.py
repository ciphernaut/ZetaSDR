"""Test stand-in for a program that takes files, driven by external_decode's tests.

Takes `--file PATH` (repeatable: each file's text is read), `--out DIR` (a directory it
checks) and `--in PATH` (the input to read; stdin when absent). At once it prints one
JSON line: `texts` (the file texts in order) and `text` (the first), the mode of the first
file and of its directory (`file_mode`, `files_dir_mode`), the run directory that holds
them (`run`), whether `--out` is a writable directory and its mode, and, when the first
file's text says `port=N`, `port` and `port_free` (whether this program can bind it).
`--cache DIR` first makes DIR with a file in it and leaves DIR read-only, as a program may.
The same line says how the program was started: its working directory (`cwd` and its
mode), the `LAUNCHED` variable a launcher of its own exports, whether a `marker` file is
in its working directory, and its `pid` and `ppid`. When the first file's text says
`exit=N`, it exits `N` at once, its input unread. Then it reads its input to its end,
prints `{"text": "input ended", "n": <bytes>}` and exits 0.
"""

import json
import os
import re
import socket
import sys


def mode(path):
    return format(os.stat(path).st_mode & 0o777, "04o")


def port_free(port):
    s = socket.socket()
    try:
        s.bind(("127.0.0.1", port))
        return True
    except OSError:
        return False
    finally:
        s.close()


def main(argv):
    files, out, src, cache, links, locked = [], None, None, None, [], None
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--file":
            files.append(argv[i + 1])
        elif a == "--out":
            out = argv[i + 1]
        elif a == "--in":
            src = argv[i + 1]
        elif a == "--cache":
            cache = argv[i + 1]
        elif a == "--link":
            links.append(argv[i + 1])
        elif a == "--locked":
            locked = argv[i + 1]
        else:
            print(f"fake_files: unknown argument {a}", file=sys.stderr)
            return 2
        i += 2
    for spec in links:
        # `LINK=TARGET`: a symbolic link, made as the program would make one.
        link, target = spec.split("=", 1)
        os.symlink(target, link)
    if locked is not None:
        # A directory with a file in it, left unreadable (mode 0000) as a program may.
        os.makedirs(locked)
        with open(os.path.join(locked, "blob"), "w", encoding="utf-8") as h:
            h.write("locked\n")
        os.chmod(locked, 0o000)
    if cache is not None:
        # A cache directory of its own, with a file in it, left read-only as a program may.
        os.makedirs(cache)
        with open(os.path.join(cache, "blob"), "w", encoding="utf-8") as h:
            h.write("cached\n")
        os.chmod(cache, 0o500)
    texts = []
    for f in files:
        with open(f, encoding="utf-8") as h:
            texts.append(h.read())
    info = {"texts": texts, "text": texts[0] if texts else ""}
    if files:
        info["file_mode"] = mode(files[0])
        info["files_dir_mode"] = mode(os.path.dirname(files[0]))
        info["run"] = os.path.dirname(os.path.dirname(files[0]))
    if out is not None:
        info["out_dir_is_dir"] = os.path.isdir(out)
        info["out_dir_writable"] = os.access(out, os.W_OK)
        info["out_dir_mode"] = mode(out) if os.path.isdir(out) else None
    m = re.search(r"port=(\d+)", info["text"])
    if m:
        info["port"] = int(m.group(1))
        info["port_free"] = port_free(info["port"])
    info["cwd"] = os.getcwd()
    info["cwd_mode"] = mode(info["cwd"])
    info["launched"] = os.environ.get("LAUNCHED")
    info["marker"] = os.path.isfile("marker")
    info["argv"] = sys.argv[1:]
    info["pid"] = os.getpid()
    info["ppid"] = os.getppid()
    print(json.dumps(info), flush=True)

    m = re.search(r"exit=(\d+)$", info["text"], re.M)
    if m:
        return int(m.group(1))

    stream = open(src, "rb") if src else sys.stdin.buffer
    n = 0
    while True:
        chunk = stream.read(4096)
        if not chunk:
            break
        n += len(chunk)
    print(json.dumps({"text": "input ended", "n": n}), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
