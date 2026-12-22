# files.py COUNT: list real packages from the Nix store, as "d PATH" and "f SIZE PATH", to recreate elsewhere.
import os
import random
import sys

STORE = "/nix/store/"
random.seed(11)
count = int(sys.argv[1])
packages = sorted(p for p in os.listdir(STORE) if not p.endswith(".drv"))
random.shuffle(packages)
out = open(1, "w", errors="surrogateescape")
for package in packages:
    if count <= 0:
        break
    if os.path.islink(STORE + package) or not os.path.isdir(STORE + package):
        continue
    todo, listed = [package], 0
    # No single package or folder should make up much of the list.
    while todo and listed < 40000:
        folder = todo.pop()
        out.write(f"d {folder}\n")
        listed += 1
        for e in list(os.scandir(STORE + folder))[:3000]:
            path = f"{folder}/{e.name}"
            if "\n" in path:
                continue
            if e.is_dir(follow_symlinks=False):
                todo.append(path)
            else:
                out.write(f"f {min(e.stat(follow_symlinks=False).st_size, 1 << 20)} {path}\n")
                listed += 1
    count -= listed
