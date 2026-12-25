#!/bin/sh
# Fonts for the render tests, and musl for the static binary.
set -eu
packages='fontconfig fonts-noto-core fonts-noto-mono fonts-noto-color-emoji fonts-dejavu fonts-stix musl-tools'
fetch() {
    sudo timeout "$1" apt-get update && sudo timeout "$1" apt-get install -y --no-install-recommends --download-only $packages
}
# Azure's mirror is sometimes very slow, and the next in the list is Ubuntu's own.
if ! fetch 60; then
    echo '::warning::The package mirror is slow or down, so trying the next one'
    sudo sed -i '/azure/d' /etc/apt/apt-mirrors.txt
    fetch 300
fi
sudo apt-get install -y --no-install-recommends $packages
