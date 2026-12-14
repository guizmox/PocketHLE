#!/usr/bin/env bash
# All CI build dependencies come from Ubuntu. Keep unrelated runner feeds
# out of both index refresh and installation without changing system sources.
set -euo pipefail
sources=/etc/apt/sources.list.d/ubuntu.sources
if [[ ! -s "$sources" ]]; then
    sources=/etc/apt/sources.list
fi
options=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=- -o Acquire::Retries=3)
sudo apt-get "${options[@]}" update
sudo apt-get "${options[@]}" install -y "$@"
