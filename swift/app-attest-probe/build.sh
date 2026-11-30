#!/bin/sh
set -e

cd "$(dirname "$0")"
APP=build/AppAttestProbe.app

rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS"
cp Info.plist "${APP}/Contents/"
swiftc -O -target arm64-apple-macos13.5 main.swift -o "${APP}/Contents/MacOS/AppAttestProbe"

if [ -n "${PROFILE}" ]; then
    cp "${PROFILE}" "${APP}/Contents/embedded.provisionprofile"
    codesign --force --options runtime --timestamp \
        --entitlements ../../src-tauri/Installer.entitlements \
        --sign "Developer ID Application: defguard sp. z o.o. (82GZ7KN29J)" "${APP}"
else
    codesign --force --sign - "${APP}"
fi
