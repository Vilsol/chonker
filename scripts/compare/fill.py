# fill.py LIST DIR: create the files in LIST, with space for their contents but, if over 2 KiB, none written.
import os
import sys

files, target = sys.argv[1:]
files = open(files, "rb")
os.chdir(target)
zfs = target.endswith("zfs")
for line in files:
    kind, rest = line.rstrip(b"\n").split(b" ", 1)
    if kind == b"d":
        os.makedirs(rest, exist_ok=True)
        continue
    size, path = rest.split(b" ", 1)
    size = int(size)
    fd = os.open(path, os.O_CREAT | os.O_WRONLY, 0o644)
    if size <= 2048:
        os.write(fd, b"Z" * size)
    elif zfs:
        os.ftruncate(fd, size)  # it can't reserve space
    else:
        os.posix_fallocate(fd, 0, size)
    os.close(fd)
