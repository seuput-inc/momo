#!/usr/bin/env bash
# Source from the two mac-update-candidate steps, which share the pinned checks.
set -euo pipefail
dmg=$1
PIN=$(jq -er .certificateSha1 scripts/mac-signing.json)
REQUIREMENT="identifier \"com.seuput.momo\" and certificate root = H\"$PIN\""
APP="$W/mount/Momo.app"
# Each DMG is mounted once (-noverify: hdiutil's checksum pass reads every byte; the signatures are what count) and
# each bundle is deep-verified once: the candidate here, the starting release by mac-update-gate.sh on the copy it
# installs. The gate takes the candidate's checks from NEXT_VERIFIED_REQUIREMENT and does not mount it again.
hdiutil attach -readonly -nobrowse -noautoopen -noverify -mountpoint "$W/mount" "$dmg"
[[ "$dmg" != "$NEXT_DMG" ]] || codesign --verify --deep --strict "$APP"
codesign --verify --strict -R "=$REQUIREMENT" "$APP" ||
  { echo '::error::The app must carry the pinned release signature; an ad-hoc branch build does not qualify'; exit 1; }
[[ "$(codesign -d -r- "$APP" 2>&1 | sed -n 's/^designated => //p')" == "$REQUIREMENT" ]]
expected=${OLD_TAG#v}
if [[ "$dmg" == "$NEXT_DMG" ]]; then
  expected=$NEXT_VERSION
  hash=$(codesign -dv --verbose=4 "$APP" 2>&1 | sed -n 's/^CDHash=//p')
  [[ "$hash" =~ ^[0-9a-f]{40}$ ]]
  echo "CANDIDATE_CDHASH=$hash" >> "$GITHUB_ENV"
  echo "NEXT_VERIFIED_REQUIREMENT=$REQUIREMENT" >> "$GITHUB_ENV"
fi
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")" == "$expected" ]]
if [[ "$dmg" != "$NEXT_DMG" ]]; then
  ditto "$APP" "$W/baseline.app"
fi
hdiutil detach "$W/mount"
