#!/bin/sh
# Fetches Sparkle into ./Sparkle for the DMG build and signs it when APPLE_SIGNING_IDENTITY is set.
set -e

VERSION=2.10.1
SHA256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
DST="${PWD}/Sparkle"
FRAMEWORK="${DST}/Sparkle.framework"

if [ "$(cat "${DST}/.version" 2>/dev/null)" != "${VERSION}" ]; then
    rm -f -r "${DST}"
    mkdir -p "${DST}"
    ARCHIVE="${DST}/Sparkle.tar.xz"
    curl -fsSL -o "${ARCHIVE}" \
        "https://github.com/sparkle-project/Sparkle/releases/download/${VERSION}/Sparkle-${VERSION}.tar.xz"
    echo "${SHA256}  ${ARCHIVE}" | shasum -a 256 -c -
    tar -xf "${ARCHIVE}" -C "${DST}" ./Sparkle.framework ./bin
    rm "${ARCHIVE}"
    # Only sandboxed apps need Sparkle's XPC services.
    rm -f -r "${FRAMEWORK}/XPCServices" "${FRAMEWORK}/Versions/B/XPCServices"
    echo "${VERSION}" > "${DST}/.version"
fi

if [ -n "${APPLE_SIGNING_IDENTITY}" ]; then
    # Signing the framework doesn't re-sign the helpers inside it, so sign inside-out.
    for ITEM in Versions/B/Autoupdate Versions/B/Updater.app .; do
        codesign --force --options runtime --timestamp \
            --sign "${APPLE_SIGNING_IDENTITY}" "${FRAMEWORK}/${ITEM}"
    done
fi
