#!/usr/bin/env bash
# Make the kernel forget cached files, so that the next scan reads from disk. Needs sudo, whose
# password prompt stays away for as long as this keeps being run.
sync
echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
