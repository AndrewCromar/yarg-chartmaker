#!/usr/bin/env bash
# Install the finished package and have the app replace itself with the newest
# release, as its Update button does: try-update.sh linux|windows|mac
# Meant for a throwaway machine: on Windows it uses the real account.
set -euo pipefail
cd "$(dirname "$0")/.."
dist=$PWD/dist
home=$(mktemp -d)

case $1 in
linux)
  tar -C "$home" -xzf "$dist/yarg-chartmaker-linux.tar.gz"
  env -u XDG_DATA_HOME HOME="$home" "$home/yarg-chartmaker-linux/install.sh"
  place=$home/.local/lib/yarg-chartmaker
  program=$place/chartmaker
  ;;
windows)
  MSYS_NO_PATHCONV=1 "$dist/yarg-chartmaker-windows-setup.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
  place=$LOCALAPPDATA\\Programs\\Chartmaker
  program=$(cygpath "$place")/chartmaker.exe
  ;;
mac)
  disk=$(mktemp -d)
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$disk" "$dist/yarg-chartmaker-mac.dmg"
  place=$home/Chartmaker.app
  ditto "$disk/Chartmaker.app" "$place"
  hdiutil detach -quiet "$disk"
  program=$place/Contents/MacOS/chartmaker
  ;;
esac
"$program" --version

# Built with the real home, but run with the one that has the app.
test=$(cargo test --release --locked -p chartmaker --lib --no-run --message-format=json \
  | grep '"profile".*"test":true' | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)
test=${test//\\\\/\/}
export CHARTMAKER_PLACE=$place TMPDIR=$home
[ "$1" = windows ] && TMP=$(cygpath -w "$home") && TEMP=$TMP && export TMP TEMP
for try in 1 2 3 4; do
  if [ "$1" = linux ]; then
    env -u XDG_DATA_HOME HOME="$home" "$test" installs_a_release --ignored && break
  else
    "$test" installs_a_release --ignored && break
  fi
  # GitHub only answers so many questions from machines that share an address.
  [ "$try" -lt 4 ] || exit 1
  sleep 60
done

# The Windows installer goes on after the app has closed.
version=$(cat "$home/chartmaker-updated-to")
for _ in $(seq 60); do
  now=$("$program" --version 2> /dev/null | tr -d '\r' || true)
  [ "$now" != "chartmaker $version" ] || break
  sleep 1
done
echo "Now it's $now, and it should be chartmaker $version."
test "$now" = "chartmaker $version"
