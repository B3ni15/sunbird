#!/bin/sh
# Installs Sunbird for Desktop Phoenix on macOS: a launcher that injects the
# loader into Discord, and a small Sunbird.app that starts it from Spotlight.
#
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-macos.sh | sh
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-macos.sh | sh -s -- "/path/to/Discord Phoenix.app"
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-macos.sh | sh -s -- --no-runtime
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-macos.sh | sh -s -- --uninstall
#
# SUNBIRD_SITE points it at a local server for testing.
set -eu

site=${SUNBIRD_SITE:-https://assets.sunbird.tools}
home=${XDG_DATA_HOME:-$HOME/Library/Application Support}/sunbird
wrapper=$HOME/Applications/Sunbird.app

if [ "${1:-}" = --uninstall ]; then
   rm -rf "$home" "$wrapper"
   echo "Sunbird is uninstalled. Discord Phoenix was re-signed to install it and stays"
   echo "that way: reinstall Discord Phoenix to restore Apple's original signature."
   exit 0
fi

no_runtime=
while [ "${1:-}" = --no-runtime ] || [ "${1:-}" = --gate-only ]; do
   no_runtime=1
   shift
done

# What the site serves is loaded into Discord, so only https, or plain http to
# this machine for testing.
case $site in
   https://*) proto==https ;;
   http://127.0.0.1 | http://127.0.0.1[:/]* | http://localhost | http://localhost[:/]*) proto==http ;;
   *)
      echo "SUNBIRD_SITE must be https:// or a localhost server, not $site" >&2
      exit 1
      ;;
esac

# DYLD_INSERT_LIBRARIES splits on colons. Spaces are fine, the default
# ~/Library/Application Support has one, and every use below is quoted.
case $home in
   *[:\"\$\`\\\']*)
      echo "Sunbird can't be installed under $home: set XDG_DATA_HOME to a path without colons or quotes." >&2
      exit 1
      ;;
esac

# The loader is arm64 only.
if [ "$(uname -m)" != arm64 ]; then
   echo "Sunbird for macOS needs an Apple Silicon Mac." >&2
   exit 1
fi

script="curl -fsSL $site/plugins/sunbird-macos.sh | sh -s --"
app=${1:-}
if [ -n "$app" ] && [ ! -x "$app/Contents/MacOS/Discord" ]; then
   echo "No Discord Phoenix at $app. Pass the path of Discord Phoenix.app:" >&2
   echo "  $script \"/path/to/Discord Phoenix.app\"" >&2
   exit 1
fi
if [ -z "$app" ]; then
   for dir in "/Applications" "$HOME/Applications"; do
      if [ -x "$dir/Discord Phoenix.app/Contents/MacOS/Discord" ]; then
         app=$dir/Discord\ Phoenix.app
         break
      fi
   done
fi
if [ -z "$app" ]; then
   cat >&2 <<EOF
Couldn't find Discord Phoenix. Looked for Discord Phoenix.app in /Applications
and ~/Applications.

Install Discord Phoenix, then run this again, or pass its path:
  $script "/path/to/Discord Phoenix.app"
EOF
   exit 1
fi
app=$(cd "$app" && pwd -P)
echo "Using Discord Phoenix at $app"

# Single-quotes a value for the generated launcher.
q() { printf "'%s'" "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }

mkdir -p "$home"

# Discord is hardened-runtime signed, and macOS ignores DYLD_INSERT_LIBRARIES
# for those. Signing it again ad hoc with these entitlements lets the loader in.
# That drops Apple's TeamID, so keychain groups and associated domains (the web
# login) stop working, but the token session survives. A Discord update replaces
# the binary and restores the original signature, so run this again after one.
cat >"$home/entitlements.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
   <key>com.apple.security.cs.disable-library-validation</key>
   <true/>
   <key>com.apple.security.cs.allow-dyld-environment-variables</key>
   <true/>
   <key>com.apple.security.cs.allow-unsigned-executable-memory</key>
   <true/>
   <key>com.apple.security.get-task-allow</key>
   <true/>
</dict>
</plist>
EOF
if [ ! -w "$app/Contents/MacOS" ]; then
   echo "Can't write to $app. Run this again with sudo, or copy Discord Phoenix.app somewhere you own." >&2
   exit 1
fi
# The entitlements go on both signatures: signing the bundle again without them
# would strip them from the main executable.
codesign --force --deep --sign - --options runtime \
   --entitlements "$home/entitlements.plist" "$app/Contents/MacOS/Discord"
codesign --force --deep --sign - --options runtime \
   --entitlements "$home/entitlements.plist" "$app"

# The launcher brings the loader up to the site's version before each start,
# and keeps the one it has when offline. Each run downloads to its own file, so
# two starts at once never load a half-written one.
cat >"$home/sunbird" <<EOF
#!/bin/sh
home=$(q "$home")
site=$(q "$site")
fetch() { curl -fsSL --proto $proto --proto-redir =https "\$@" 2>/dev/null; }
version=\$(fetch --max-time 5 "\$site/version.json" |
   sed -n 's/.*"loader": *"\([^"]*\)".*/\1/p')
if [ -n "\$version" ] && [ "\$version" != "\$(cat "\$home/version" 2>/dev/null)" ]; then
   tmp=\$(mktemp "\$home/libphoenix.dylib.XXXXXX")
   # arm64 refuses unsigned code, even with library validation off.
   if fetch --max-time 60 -o "\$tmp" "\$site/plugins/libphoenix-macos-arm64.dylib" &&
      codesign --force --sign - "\$tmp" 2>/dev/null; then
      mv "\$tmp" "\$home/libphoenix.dylib"
      echo "\$version" >"\$home/version"
   else
      rm -f "\$tmp"
   fi
fi
[ "\${1:-}" = --update ] && exit 0
while [ "\${1:-}" = --no-runtime ] || [ "\${1:-}" = --gate-only ]; do
   export SUNBIRD_GATE_ONLY=1
   shift
done
# A second Discord hands off to the running one and exits, so one running
# without Sunbird is restarted with it. Only processes whose executable is
# exactly this binary count, never Discord's helpers or anything else.
discord=$(q "$app")/Contents/MacOS/Discord
pids= sunbird=
for pid in \$(ps -axo pid=,comm= |
   awk -v c="\$discord" '{ p = \$1; sub(/^ *[0-9]+ /, ""); if (\$0 == c) print p }'); do
   pids="\$pids \$pid"
   lsof -p "\$pid" 2>/dev/null | grep -q libphoenix && sunbird=1
done
if [ -n "\$pids" ] && [ -z "\$sunbird" ]; then
   kill \$pids 2>/dev/null
   for _ in 1 2 3 4 5 6 7 8 9 10; do
      alive=
      for pid in \$pids; do kill -0 "\$pid" 2>/dev/null && alive=1; done
      [ -z "\$alive" ] && break
      sleep 0.5
   done
fi
[ -f "\$home/libphoenix.dylib" ] &&
   export DYLD_INSERT_LIBRARIES="\$home/libphoenix.dylib\${DYLD_INSERT_LIBRARIES:+:\$DYLD_INSERT_LIBRARIES}"
exec "\$discord" "\$@"
EOF
chmod +x "$home/sunbird"

# Spotlight and Finder only launch bundles, so a minimal one runs the launcher.
exec_args=
[ -n "$no_runtime" ] && exec_args=" --no-runtime"
rm -rf "$home/Sunbird.app"
mkdir -p "$home/Sunbird.app/Contents/MacOS"
cat >"$home/Sunbird.app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
   <key>CFBundleExecutable</key>
   <string>Sunbird</string>
   <key>CFBundleIdentifier</key>
   <string>tools.sunbird.launcher</string>
   <key>CFBundleName</key>
   <string>Sunbird</string>
   <key>CFBundlePackageType</key>
   <string>APPL</string>
   <key>CFBundleVersion</key>
   <string>1</string>
</dict>
</plist>
EOF
cat >"$home/Sunbird.app/Contents/MacOS/Sunbird" <<EOF
#!/bin/sh
exec $(q "$home/sunbird")$exec_args "\$@"
EOF
chmod +x "$home/Sunbird.app/Contents/MacOS/Sunbird"
where=$home/Sunbird.app
# A copy rather than a link, since Spotlight skips symlinked apps. It only
# points at the launcher, so it never goes stale.
if [ -d "$HOME/Applications" ]; then
   rm -rf "$wrapper"
   cp -R "$home/Sunbird.app" "$wrapper"
   where=$wrapper
fi

# First download now, so a missing network shows up here rather than as a
# Discord without Sunbird.
echo "Downloading Sunbird..."
rm -f "$home/version"
"$home/sunbird" --update
if [ -f "$home/libphoenix.dylib" ]; then
   echo "Sunbird is installed. Open \"Sunbird\" from Spotlight to start Discord with it: $where"
else
   echo "Installed, but downloading Sunbird failed. It will retry each time you open it." >&2
fi
echo "It runs Discord from $app: if you move or replace it, or Discord updates itself, run this again."
