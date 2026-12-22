# Using chonker

`chonker PATH` opens the browser. Without a path it opens the current folder. When the output goes to
a pipe or a file, it [prints sizes](#printing-and-scripting) instead.

## Views

Views 2 to 6 cover everything below the folder you have open, however deep.

| Key | View | Shows |
|---|---|---|
| `1` | Folders | What is in this folder, with a treemap of whatever is selected |
| `2` | Biggest files | The 1000 largest |
| `3` | File types | Space by file extension; open a type to see its files |
| `4` | Untouched for a year | Whole folders where possible, otherwise single files |
| `5` | What changed | What grew, shrank, moved, appeared or vanished since an earlier scan |
| `6` | Duplicates | Files with the same contents |

**Untouched** goes by the time the system last recorded a change to a file, not by its modification
date, which archives and package managers often set to years ago. Linux doesn't reliably record
reads, so a file you open every day but never change also shows up here.

**What changed** compares with the latest scan that is at least 20 hours old, or the oldest one there
is. `<` and `>` step through the others. Only changes of 1 MiB and up are listed. To compare with a
scan you [saved yourself](#comparing-scans), use `--compare`.

**Duplicates** only starts when you press `enter`, because it has to read files. It looks at files of
1 MiB and up that share their size with another, compares samples, and reads in full what still looks
the same. `.git` and system folders are left out. Hardlinks don't count as duplicates, since they take
no extra space. `space` on a group marks every copy but the oldest.

## Keys

| Key | |
|---|---|
| `↑` `↓`, `j` `k` | move |
| `→`, `enter`, `l` | open |
| `←`, `backspace`, `h` | back to the parent |
| `tab`, `1` to `6` | switch view |
| `/` | filter the list; `esc` clears it |
| `s` `n` `c` `m` | sort by size, name, number of items, date; again to reverse |
| `a` | switch between space on disk and file sizes |
| `space` | mark or unmark for deletion |
| `d` | review what is marked |
| `u` | unmark everything |
| `r` | rescan |
| `<` `>` | compare with an older or newer scan |
| `?` | all keys |
| `q` | quit |

With the mouse, click to select and click again to open. Right-click goes back. Tiles, column
headers and the path at the top are clickable too.

## Deleting

Mark things with `space`, then press `d` to review them. The review says how much space you get back,
including when hardlinks elsewhere keep the data alive. From there:

- `m` moves everything to the trash. You get the space back once you empty it.
- `p` deletes forever, after you type `delete` and press enter.

The trash is the one your desktop uses, or `.Trash-<user id>` at the top of another drive. chonker
only ever moves within a drive. If a drive can't hold a trash, it says so and leaves the file alone.
**Under `sudo`, files go to root's trash, not yours.**

chonker refuses to delete:

- the folder you opened, and top-level folders such as `/opt`
- whole home folders
- anything in `/etc`, `/usr`, `/var/lib`, `/boot`, `/nix` and other system folders
- an item that has been replaced by something else since the scan
- a folder with another drive mounted inside it

Deleting forever is stricter. It also refuses files modified since the scan, and folders that have
gained files since. Before a marked duplicate goes, by either route, one of the copies you are keeping
must still be there with the same size and modification date. If you mark every copy, the review warns
you but doesn't stop you.

`esc` stops after the item being deleted. Nothing can be deleted while browsing a saved scan.

## Printing and scripting

Output is printed when it isn't going to a terminal, or with any of `-p`, `-d`, `-b`, `--total`,
`--save` and `--timings`.

```sh
chonker -p /srv          # what is directly inside, largest first, then the total
chonker -d 2 /srv        # two levels deep
chonker -b /srv          # in bytes
chonker --total /srv     # just the total
```

Each line is a size, a tab and a name. Sizes are space on disk, like `du`, with hardlinked files
counted once. `--apparent` shows file sizes instead.

chonker exits with an error, and says how many folders it had to skip, if a scan couldn't read
something. The browser says so too. Results from the cache don't.

## Fresh or cached

A finished scan is kept, and reused for 24 hours if you scan the same folder again. chonker throws it
out early only when something was added to or removed from that folder directly. Changes further down
go unnoticed, so press `r` or pass `--force` when you need current numbers. `--cache-ttl SECONDS` or
`CHONKER_CACHE_TTL` changes the 24 hours.

`--no-index` scans from scratch and leaves nothing behind: no cache, and no history to compare with.

## Comparing scans

chonker remembers earlier scans by itself, for view 5. To keep one for good, or to compare in a
script, save it:

```sh
chonker /srv --save monday.db              # scan now and save the result
chonker /srv --compare monday.db           # browse what changed since
chonker -p /srv --compare monday.db        # print it
chonker --open monday.db                   # browse the saved scan itself
```

The file is an ordinary [SQLite database](SCHEMA.md). It doesn't hold the change times that the
"untouched" view needs, so there that view falls back to modification dates.

## Other options

`-x` also scans other filesystems mounted below the folder. (`du -x` means the opposite.) If there
are any, even ext4 is scanned the [slower way](how-it-works.md). `-j N` sets the number of threads.
`--light`, `--dark` and `--no-color` override the detected colours, and `--timings` shows where the
time went. `chonker --help` lists everything.
