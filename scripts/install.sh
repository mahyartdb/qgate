#!/bin/sh
# Qgateway installer for Linux and macOS (POSIX sh).
#
# Installs the qgateway binary into a folder of your choice, verifies its
# SHA-256 checksum against the release's SHA256SUMS.txt, adds the folder to
# your PATH, and prints where it installed.
#
# Usage:
#   ./install.sh                          # asks for the install folder,
#                                         # downloads the latest release
#   ./install.sh --binary-path ./qgateway # installs a local build, no download
#   ./install.sh --version v0.1.0         # downloads that release tag
#   ./install.sh --install-dir ~/bin
#   ./install.sh --token "$GITHUB_TOKEN"  # a private repository's release
#
# A private repository's release assets need a GitHub token with read access,
# passed through --token or the GITHUB_TOKEN environment variable.
#
# The binary is unsigned. On macOS, Gatekeeper may refuse a downloaded
# binary; verify the checksum, then clear the quarantine:
#   xattr -d com.apple.quarantine <install dir>/qgateway

set -eu

REPO="mahyartdb/qgate"
DEFAULT_DIR="$HOME/.local/bin"
SUM_FILE="SHA256SUMS.txt"
OS=""
ARCH=""
BINARY_PATH=""
BINARY_PATH_BEFORE=""
VERSION=""
INSTALL_DIR=""
TOKEN="${GITHUB_TOKEN:-}"
TEMP_EXTRACT_DIR=""

die() {
    echo "install.sh: $1" >&2
    exit 2
}

usage() {
    sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
}

ask_install_dir() {
    if [ -n "$INSTALL_DIR" ]; then
        return 0
    fi
    printf "Where should Qgateway be installed? [%s]\n" "$DEFAULT_DIR"
    printf "Install folder: "
    IFS= read -r answer || answer=""
    if [ -n "$answer" ]; then
        INSTALL_DIR="$answer"
    else
        INSTALL_DIR="$DEFAULT_DIR"
    fi
}

detect_platform() {
    OS="$(uname -s)"
    ARCH="$(uname -m)"
    case "$OS" in
        Linux) OS="linux" ;;
        Darwin) OS="macos" ;;
        *) die "unsupported operating system '$(uname -s)'. Qgateway installs on Linux and macOS." ;;
    esac
    case "$ARCH" in
        x86_64|amd64) ARCH="x86_64" ;;
        aarch64|arm64) ARCH="aarch64" ;;
        *) die "unsupported architecture '$(uname -m)'. Qgateway builds for x86_64 and aarch64." ;;
    esac
    if [ "$OS" = "linux" ] && [ "$ARCH" = "aarch64" ]; then
        die "no build of Qgateway exists for linux/aarch64. Supported: linux/x86_64, macos/aarch64, windows/x86_64."
    fi
}

target_triple() {
    case "$OS-$ARCH" in
        linux-x86_64) echo "x86_64-unknown-linux-gnu" ;;
        macos-aarch64) echo "aarch64-apple-darwin" ;;
        *) die "no release target for $OS/$ARCH" ;;
    esac
}

sha256_of() {
    # Print the sha256 of a file, by whatever tool exists.
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        die "neither sha256sum nor shasum is available; cannot verify a checksum. Install one and retry."
    fi
}

expected_sum() {
    # Print the expected sha256 for the binary name from SHA256SUMS.txt text
    # on stdin, or nothing if the file does not name it.
    binary_name="$1"
    while IFS= read -r line; do
        sum=$(printf '%s\n' "$line" | awk '{print $1}')
        name=$(printf '%s\n' "$line" | awk '{print $2}')
        case "$sum" in
            [0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]*) ;;
            *) continue ;;
        esac
        if [ "$name" = "$binary_name" ]; then
            printf '%s\n' "$sum"
            return 0
        fi
    done
    return 1
}

verify_checksum() {
    # verify_checksum <file> <name> <sums-text-file>; exits nonzero on mismatch.
    file="$1"
    name="$2"
    sums="$3"
    actual=$(sha256_of "$file")
    echo "SHA-256 of the installed binary:"
    echo "  $actual"
    if ! expected=$(expected_sum "$name" < "$sums"); then
        echo "WARNING: $SUM_FILE names no $name. Cannot verify the checksum." >&2
        echo "Compare the hash above with the release page by hand." >&2
        return 0
    fi
    lower=$(printf '%s' "$expected" | tr 'A-F' 'a-f')
    if [ "$actual" != "$lower" ]; then
        echo "CHECKSUM MISMATCH for $file: expected $lower, got $actual." >&2
        echo "The download is corrupt or tampered with. Delete it and do not run it." >&2
        return 1
    fi
    echo "Checksum verified against $SUM_FILE."
    return 0
}

download() {
    triple=$(target_triple)
    temp="${TMPDIR:-/tmp}/qgateway-install.$$"
    mkdir -p "$temp"
    trap 'rm -rf "$temp"' EXIT INT TERM

    archive_name="qgateway-$triple.tar.gz"
    archive="$temp/$archive_name"
    sums_path="$temp/$SUM_FILE"

    if [ -n "$TOKEN" ]; then
        # A private repository serves release assets only through the API.
        api="https://api.github.com/repos/$REPO/releases"
        auth="Authorization: Bearer $TOKEN"
        if [ -n "$VERSION" ]; then
            release_json=$(curl -fsSL -H 'User-Agent: qgateway-installer' -H "$auth" "$api/tags/$VERSION") \
                || die "could not read release $VERSION; check the tag and the token."
        else
            release_json=$(curl -fsSL -H 'User-Agent: qgateway-installer' -H "$auth" "$api/latest") \
                || die "could not read the latest release; check the network or pass --version <tag>."
            VERSION=$(printf '%s\n' "$release_json" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
            [ -n "$VERSION" ] || die "could not find the latest release tag; pass --version <tag>."
        fi
        echo "Downloading Qgateway $VERSION for $OS ($ARCH)..."
        asset_url() {
            # The API answers minified or pretty JSON; split on commas so
            # each field is its own record and the asset URL is remembered
            # until the matching name field follows it.
            printf '%s' "$release_json" | tr ',' '\n' | awk -v want="$1" '
                /"url": *"https:\/\/api\.github\.com\/repos\/[^"]*\/releases\/assets\/[0-9]+"/ {
                    url = $0
                    sub(/.*"url": *"/, "", url)
                    sub(/".*/, "", url)
                }
                /"name": *"/ {
                    name = $0
                    sub(/.*"name": *"/, "", name)
                    sub(/".*/, "", name)
                    if (name == want) { print url; exit }
                }
            '
        }
        for pair in "$archive_name:$archive" "$SUM_FILE:$sums_path"; do
            name=${pair%%:*}
            dest=${pair#*:}
            url=$(asset_url "$name")
            [ -n "$url" ] || die "release $VERSION has no $name asset."
            curl -fsSL -H 'User-Agent: qgateway-installer' -H "$auth" -H 'Accept: application/octet-stream' -o "$dest" "$url" \
                || die "download of $name failed."
        done
    else
        if [ -n "$VERSION" ]; then
            base="https://github.com/$REPO/releases/download/$VERSION"
        else
            # Latest release tag through the GitHub API.
            tag=$(curl -fsSL -H 'User-Agent: qgateway-installer' "https://api.github.com/repos/$REPO/releases/latest" \
                | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
            [ -n "$tag" ] || die "could not find the latest release tag; pass --version <tag>."
            VERSION="$tag"
            base="https://github.com/$REPO/releases/download/$VERSION"
        fi
        echo "Downloading Qgateway $VERSION for $OS ($ARCH)..."
        curl -fsSL -H 'User-Agent: qgateway-installer' -o "$archive" "$base/$archive_name" \
            || die "download failed from $base; check the network or the release tag."
        curl -fsSL -H 'User-Agent: qgateway-installer' -o "$sums_path" "$base/$SUM_FILE" \
            || die "download of $SUM_FILE failed."
    fi

    verify_checksum "$archive" "$archive_name" "$sums_path" || exit 1

    tar -xzf "$archive" -C "$temp" || die "could not unpack the archive."
    BINARY_PATH="$temp/qgateway"
    [ -f "$BINARY_PATH" ] || die "the archive contains no qgateway binary."
}

while [ $# -gt 0 ]; do
    case "$1" in
        --binary-path)
            [ $# -ge 2 ] || die "--binary-path needs a value"
            BINARY_PATH="$2"; shift 2 ;;
        --version)
            [ $# -ge 2 ] || die "--version needs a value"
            VERSION="$2"; shift 2 ;;
        --install-dir)
            [ $# -ge 2 ] || die "--install-dir needs a value"
            INSTALL_DIR="$2"; shift 2 ;;
        --token)
            [ $# -ge 2 ] || die "--token needs a value"
            TOKEN="$2"; shift 2 ;;
        --help|-h) usage ;;
        *) die "unknown option '$1'. Try --help." ;;
    esac
done

detect_platform

if [ -z "$BINARY_PATH" ] && [ -z "$VERSION" ] && ! command -v curl >/dev/null 2>&1; then
    die "curl is not available; install curl, or pass --binary-path with a local binary."
fi

# A local binary carries no SHA256SUMS.txt; print its hash so it can be
# compared with the checksum you got the binary with, by hand.
if [ -n "$BINARY_PATH" ]; then
    BINARY_PATH_BEFORE="$BINARY_PATH"
    [ -f "$BINARY_PATH" ] || die "binary not found: $BINARY_PATH"
    hash=$(sha256_of "$BINARY_PATH")
    echo "SHA-256 of the local binary:"
    echo "  $hash"
else
    download
    TEMP_EXTRACT_DIR="$(dirname "$BINARY_PATH")"
fi

ask_install_dir

case "$INSTALL_DIR" in
    /*) ;;                      # absolute: fine
    *..*) die "install folder must be absolute and without '..': $INSTALL_DIR" ;;
    *) INSTALL_DIR="$PWD/$INSTALL_DIR" ;;
esac

mkdir -p "$INSTALL_DIR"
target="$INSTALL_DIR/qgateway"
cp "$BINARY_PATH" "$target"
chmod 755 "$target"

# An archive install also carries resources/ and public/ beside the binary;
# the Host serves them from the folder it sits in.
if [ -z "$BINARY_PATH_BEFORE" ] && [ -d "$TEMP_EXTRACT_DIR" ]; then
    for name in resources public; do
        if [ -d "$TEMP_EXTRACT_DIR/$name" ]; then
            cp -r "$TEMP_EXTRACT_DIR/$name" "$INSTALL_DIR/$name"
        fi
    done
fi

# Add to PATH in the shell rc, once.
case "$OS" in
    macos) rc_file="$HOME/.zshrc"; [ -f "$HOME/.bashrc" ] && [ ! -f "$rc_file" ] && rc_file="$HOME/.bashrc" ;;
    *) rc_file="$HOME/.bashrc" ;;
esac
if [ -f "$rc_file" ] && grep -qF "PATH=\"$INSTALL_DIR:\$PATH\"" "$rc_file" 2>/dev/null; then
    echo "$rc_file already puts $INSTALL_DIR on the PATH"
elif [ -f "$rc_file" ] && grep -qF "$INSTALL_DIR" "$rc_file" 2>/dev/null; then
    echo "$rc_file already mentions $INSTALL_DIR; not adding a duplicate"
else
    printf '\nexport PATH="%s:$PATH"\n' "$INSTALL_DIR" >> "$rc_file"
    echo "Added $INSTALL_DIR to PATH in $rc_file. Open a new terminal for it to take effect."
fi

echo
echo "Installed to: $target"
if [ "$OS" = "macos" ]; then
    echo "This release is UNSIGNED. macOS Gatekeeper may refuse it the first time you run it."
    echo "After comparing the checksum above with the one on the release page, clear the quarantine:"
    echo "  xattr -d com.apple.quarantine '$target'"
else
    echo "This release is UNSIGNED. Verify the checksum above against the release page before running it."
fi
echo
echo "Next step: open a new terminal and run:"
echo "  qgateway init --data-dir data"
echo "  qgateway start"
