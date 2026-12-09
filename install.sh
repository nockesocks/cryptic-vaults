#!/bin/sh
# Cryptic Vaults installer — downloads a verified release and installs the `cryptic-vaults` command.
#
#   One-liner:   curl -fsSL https://github.com/nockesocks/cryptic-vaults/releases/latest/download/install.sh | sh
#   From a copy: ./install.sh
#   Uninstall:   ./install.sh --uninstall
set -eu

# Latest release. Asset names carry the version, so the installer reads it from SHA256SUMS (as Cryptic Pass does).
# CRYPTIC_VAULTS_RELEASE=<url or file:// folder> picks another release folder (testing).
RELEASE="${CRYPTIC_VAULTS_RELEASE:-https://github.com/nockesocks/cryptic-vaults/releases/latest/download}"
LIB_DIR="/usr/local/lib/cryptic-vaults"
BIN="/usr/local/bin/cryptic-vaults"

# Release signing key "nocke (release signing)": every release must carry
# SHA256SUMS.asc made by the signing subkey of this primary key (40 hex chars each).
RELEASE_KEY_FPR="97E5D85B611392BA2DBF42E1D70C8C69C67514A7"
RELEASE_SUBKEY_FPR="101D0EFF1371B3AA0995BFF5DC5847FAA8B476E8"
RELEASE_KEY=$(cat <<'EOF'
-----BEGIN PGP PUBLIC KEY BLOCK-----

mDMEaxUJqxYJKwYBBAHaRw8BAQdAE/P8F2tPQfTadJemVLvt441ELYhd3JP5ExUK
vb352j+0Lm5vY2tlIChyZWxlYXNlIHNpZ25pbmcpIDxub2NrZUBoZWxsby5ub2Nr
ZS5tZT6IrwQTFgoAVxYhBJfl2FthE5K6Lb9C4dcMjGnGdRSnBQJrFQmrGxSAAAAA
AAQADm1hbnUyLDIuNSsxLjEyLDAsMwIbAQULCQgHAgIiAgYVCgkICwIEFgIDAQIe
BwIXgAAKCRDXDIxpxnUUp3KNAP9BWgHLmn0mqXwzPE1t5U4Pfe08StEtVF0InRmL
qCcAaQD+KTJAiCtlKXYxRbOYZavW1KbIwPNcRt7WK1NNnDvh5AW4MwRrFQm0Fgkr
BgEEAdpHDwEBB0CUEAB+rQvwgL1arRKsnGOR+rb6Z97IKup8lCJuBNcl3YkBEQQY
FgoAQhYhBJfl2FthE5K6Lb9C4dcMjGnGdRSnBQJrFQm0GxSAAAAAAAQADm1hbnUy
LDIuNSsxLjEyLDAsMwIbAgUJA8JnAACBCRDXDIxpxnUUp3YgBBkWCgAdFiEEEB0O
/xNxs6oJlb/13FhH+qi0dugFAmsVCbQACgkQ3FhH+qi0dugd5wD/RnqnJsAYRLYL
XzApBIbyPRIbhG9j3amrwLKuM4IU6CsBAPT/2M2T3braIEsRhjEovI5uZvwMv3mC
LCaWWyh1SHoPSKcA/3HY1KibNhKDRMgqcnU9q4nWX2UhiE9t3Jd6guccLhOzAQCr
cOWy4KD4aJBdxMQB0H373H4Hu36z7mNvmIxYYilJDw==
=3sOZ
-----END PGP PUBLIC KEY BLOCK-----
EOF
)

say()  { printf '\033[1;35m::\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m!!\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31mxx\033[0m %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'HELP'
NAME
  install.sh - install, update or remove the cryptic-vaults command
  Author: nocke

USAGE
  ./install.sh [--allow-unsigned] [--uninstall]

ARGS:

  --allow-unsigned  accepts a release without a pinned signature
  --uninstall       remove the app; your settings are kept
  --help            shows this menu

  Environment: CRYPTIC_VAULTS_RELEASE=<url> picks where the release
  files come from (default: the latest GitHub release).

EXAMPLES:

  no flags

  Download the latest release, check it, and install or update. On
  Linux this needs root or sudo. On macOS it unpacks into
  ~/.local/share/cryptic-vaults and builds the container image; it
  does NOT start the app. Start it afterwards with cryptic-vaults.

  ./install.sh

  --uninstall

  Remove the app, and on macOS its VM and image.

  ./install.sh --uninstall

  One line, always the latest version:

  curl -fsSL https://github.com/nockesocks/cryptic-vaults/releases/\
latest/download/install.sh | sh
HELP
}

# Globals set by main
ALLOW_UNSIGNED=0
MODE=install
OS=""
ARCH=""
SUDO=""
SUMCHECK=""
WORK=""
STAGE=""
VERSION=""
TARBALL=""

cleanup() {
    [ -z "$WORK" ] || rm -rf "$WORK"
    [ -z "$STAGE" ] || rm -rf "$STAGE"
}

parse_args() {
    while [ $# -gt 0 ]; do
        case $1 in
            --help) usage; exit 0 ;;
            --allow-unsigned) ALLOW_UNSIGNED=1 ;;
            --uninstall) MODE=uninstall ;;
            *) printf 'install.sh: unknown flag: %s (see --help)\n' "$1" >&2; exit 2 ;;
        esac
        shift
    done
}

detect_system() {
    OS=$(uname -s)
    ARCH=$(uname -m)
    case "$OS" in
        Darwin) OS=macos; case "$ARCH" in arm64|x86_64) ;; *) die "unsupported CPU: $ARCH" ;; esac ;;
        Linux)  OS=linux; case "$ARCH" in x86_64|aarch64) ;; *) die "unsupported CPU: $ARCH" ;; esac ;;
        *) die "unsupported system: $OS" ;;
    esac
}

# ── uninstall (before anything is downloaded) ─────────────────────────
do_uninstall() {
    if [ "$OS" = macos ]; then
        say "removing Cryptic Vaults (its VM, image and command)"
        colima delete -f cryptic-vaults </dev/null >/dev/null 2>&1 || true
        rm -rf "$HOME/.local/share/cryptic-vaults"
        rm -f "$HOME/.local/bin/cryptic-vaults"
        say "done (your settings in ~/.config/cryptic-vaults/tui were left alone)"
    else
        if [ "$(id -u)" -eq 0 ]; then SUDO=""; else
            command -v sudo >/dev/null 2>&1 || die "needs root or sudo"
            SUDO="sudo"
        fi
        say "removing Cryptic Vaults"
        $SUDO rm -f "$BIN"
        $SUDO rm -rf "$LIB_DIR"
        say "done (your settings in ~/.config/cryptic-vaults were left alone)"
    fi
}

gpg_hint() {
    if [ "$OS" = macos ]; then printf 'brew install gnupg'
    elif command -v pacman >/dev/null 2>&1; then printf 'sudo pacman -S gnupg'
    elif command -v apt-get >/dev/null 2>&1; then printf 'sudo apt-get install gnupg'
    elif command -v dnf >/dev/null 2>&1; then printf 'sudo dnf install gnupg2'
    elif command -v zypper >/dev/null 2>&1; then printf 'sudo zypper install gpg2'
    else printf 'install the gnupg (or gnupg2) package'; fi
}

# ── checks before downloading ─────────────────────────────────────────
preflight() {
    SUDO=""
    if [ "$OS" = macos ]; then
        for c in colima docker qemu-img; do
            command -v "$c" >/dev/null 2>&1 || die "$c not found — install with: brew install colima docker docker-compose qemu"
        done
        docker compose version </dev/null >/dev/null 2>&1 || die "docker compose not found — brew install docker-compose"
    elif [ "$(id -u)" -ne 0 ]; then
        command -v sudo >/dev/null 2>&1 || die "needs root or sudo"
        SUDO="sudo"
    fi
    command -v curl >/dev/null 2>&1 || die "curl not found"
    if [ -n "$RELEASE_KEY_FPR" ]; then
        printf '%s' "$RELEASE_KEY_FPR" | grep -Eq '^[0-9A-F]{40}$' \
            || die "the pinned RELEASE_KEY_FPR is not a 40-character fingerprint"
        command -v gpg >/dev/null 2>&1 \
            || die "gpg not found (needed to check the release signature); install it with: $(gpg_hint)"
    fi
    if [ "$OS" = macos ]; then SUMCHECK="shasum -a 256 -c"; else SUMCHECK="sha256sum -c"; fi
}

# https only (and file:// only for a CRYPTIC_VAULTS_RELEASE test folder); errors stay visible
fetch() {  # fetch <name> <dest>
    if [ -n "${CRYPTIC_VAULTS_RELEASE:-}" ]; then
        curl -fsSL --proto '=https,file' --proto-redir '=https,file' --tlsv1.2 "$RELEASE/$1" -o "$2" </dev/null
    else
        curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 "$RELEASE/$1" -o "$2" </dev/null
    fi
}

refuse_unsigned() {  # only while no key is pinned
    if [ "$ALLOW_UNSIGNED" = 1 ]; then
        warn "************************************************************"
        warn "UNSIGNED: $1"
        warn "Installing anyway (--allow-unsigned). Only the checksum was"
        warn "checked, which proves nothing about who built this release."
        warn "************************************************************"
        return 0
    fi
    die "$1; refusing to install (rerun with --allow-unsigned to accept)"
}

gpg_verify() {  # checks SHA256SUMS.asc against the pinned key in a temp keyring
    GNUPGHOME="$WORK/gnupg"; export GNUPGHOME
    mkdir -m 700 "$GNUPGHOME"
    printf '%s\n' "$RELEASE_KEY" | gpg --batch --quiet --import >/dev/null 2>&1 \
        || { gpgconf --kill all 2>/dev/null; return 1; }
    status=$(gpg --batch --status-fd 1 --verify "$WORK/SHA256SUMS.asc" "$WORK/SHA256SUMS" 2>/dev/null) || status=""
    gpgconf --kill all 2>/dev/null || true
    unset GNUPGHOME
    # VALIDSIG <signing key> ... <primary key>: made by the pinned subkey of the pinned primary
    printf '%s\n' "$status" | grep -q "^\[GNUPG:\] VALIDSIG $RELEASE_SUBKEY_FPR .* $RELEASE_KEY_FPR\$"
}

# ── 1. find the tarball (the version is in its name) and verify it ────
download_and_verify() {
    say "looking up the latest release"
    fetch SHA256SUMS "$WORK/SHA256SUMS" || die "could not download SHA256SUMS from $RELEASE"
    LINE=$(grep -E "^[0-9a-f]{64}  cryptic-vaults-[^ /]+-$OS-$ARCH\.tar\.gz\$" "$WORK/SHA256SUMS" | head -n 1) || LINE=""
    [ -n "$LINE" ] || die "the release has no $OS $ARCH build"
    TARBALL=${LINE#*  }
    VERSION=${TARBALL#cryptic-vaults-}
    VERSION=${VERSION%-"$OS"-*}
    printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' \
        || die "release file name has a malformed version: $TARBALL"
    printf '%s\n' "$LINE" > "$WORK/SHA256SUMS.mine"

    say "downloading Cryptic Vaults $VERSION ($OS $ARCH)"
    fetch "$TARBALL" "$WORK/$TARBALL" || die "download of $TARBALL failed"
    say "verifying the checksum of $TARBALL"
    (cd "$WORK" && $SUMCHECK SHA256SUMS.mine >/dev/null 2>&1) \
        || die "checksum mismatch: $TARBALL is corrupt or tampered with; nothing installed"

    if [ -z "$RELEASE_KEY_FPR" ]; then
        refuse_unsigned "this installer has no release key pinned"
    else
        # a pinned key means the signature is mandatory; --allow-unsigned does not apply
        fetch SHA256SUMS.asc "$WORK/SHA256SUMS.asc" \
            || die "could not download SHA256SUMS.asc (a signature is required); nothing installed"
        say "verifying the release signature"
        gpg_verify || die "SHA256SUMS.asc is not a valid signature by $RELEASE_KEY_FPR; nothing installed"
    fi
}

# ── 2. unpack and check what is inside ────────────────────────────────
unpack_and_check() {
    mkdir "$WORK/x"
    tar -xzf "$WORK/$TARBALL" -C "$WORK/x" || die "could not unpack $TARBALL"
    if [ "$OS" = macos ]; then NEED="cryptic-vaults-mac linux/cryptic-vaults docker/Dockerfile docker/compose.yml docker/smb.conf docker/entrypoint.sh"
    else NEED="cryptic-vaults"; fi
    for f in $NEED; do
        [ -f "$WORK/x/$f" ] && [ ! -L "$WORK/x/$f" ] || die "$f is missing from $TARBALL"
    done
}

# Asks for the mac folder until the answer is JSON-safe; no terminal means the default.
ask_mount_folder() {
    folder=""
    while :; do
        printf 'Folder where unlocked sticks appear [~/cryptic-vaults]: ' >&2
        read -r folder < /dev/tty || { folder=""; printf '\n' >&2; }
        folder="${folder:-~/cryptic-vaults}"
        case "$folder" in
            *\"*|*\\*|*'
'*) warn "the folder must not contain a double quote, a backslash or a line break"
               if [ ! -r /dev/tty ]; then folder="~/cryptic-vaults"; break; fi ;;
            *) break ;;
        esac
    done
    printf '%s' "$folder"
}

# ── macOS: the app runs in a container inside a Colima VM ─────────────
install_macos() {
    SHARE="$HOME/.local/share/cryptic-vaults"
    SHIM="$HOME/.local/bin/cryptic-vaults"
    CONF="$HOME/.config/cryptic-vaults/tui/mac.json"

    # build in a staging folder; the old install and shim stay until the build succeeds
    mkdir -p "$(dirname "$SHARE")" "$HOME/.local/bin" "$(dirname "$CONF")"
    STAGE=$(mktemp -d "$SHARE.new.XXXXXX") || die "could not create a staging folder next to $SHARE"
    say "unpacking to $STAGE"
    cp -R "$WORK/x/docker" "$WORK/x/linux" "$STAGE/"
    cp "$WORK/x/cryptic-vaults-mac" "$STAGE/cryptic-vaults-mac"
    chmod 755 "$STAGE/cryptic-vaults-mac" "$STAGE/docker/entrypoint.sh" "$STAGE/linux/cryptic-vaults"

    if [ ! -f "$CONF" ]; then
        folder=$(ask_mount_folder)
        printf '{"mount_folder": "%s"}\n' "$folder" > "$CONF"
    fi

    say "building the container image (this takes a few minutes; the app is not started)"
    "$STAGE/cryptic-vaults-mac" --build </dev/null \
        || die "the image build failed; your previous install (if any) was left untouched"

    say "installing to $SHARE"
    OLD=""
    if [ -e "$SHARE" ]; then
        OLD="$SHARE.old.$$"
        mv "$SHARE" "$OLD"
    fi
    mv "$STAGE" "$SHARE" || { [ -z "$OLD" ] || mv "$OLD" "$SHARE"; die "could not move the new install into place"; }
    STAGE=""
    [ -z "$OLD" ] || rm -rf "$OLD"
    printf '#!/bin/sh\nexec "%s/cryptic-vaults-mac" "$@"\n' "$SHARE" > "$SHIM"
    chmod 755 "$SHIM"
    case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) warn "add ~/.local/bin to your PATH" ;; esac
    say "installed Cryptic Vaults $VERSION and built its image. The app is NOT running yet:"
    say "type  cryptic-vaults  to start it"
}

# ── Linux: system packages, then the binary ───────────────────────────
install_linux() {
    say "installing dependencies"
    if command -v pacman >/dev/null 2>&1; then
        $SUDO pacman -S --needed --noconfirm cryptsetup util-linux \
            e2fsprogs btrfs-progs dosfstools exfatprogs smartmontools </dev/null
    elif command -v apt-get >/dev/null 2>&1; then
        $SUDO apt-get update -q </dev/null
        $SUDO apt-get install -y cryptsetup util-linux e2fsprogs \
            btrfs-progs dosfstools exfatprogs smartmontools udev </dev/null
    elif command -v dnf >/dev/null 2>&1; then
        $SUDO dnf install -y cryptsetup util-linux e2fsprogs btrfs-progs \
            dosfstools exfatprogs smartmontools </dev/null
    elif command -v zypper >/dev/null 2>&1; then
        $SUDO zypper --non-interactive install cryptsetup util-linux e2fsprogs \
            btrfsprogs dosfstools exfatprogs smartmontools </dev/null
    else
        warn "unknown package manager — install cryptsetup and util-linux yourself"
    fi
    # Debian puts cryptsetup in /usr/sbin, which only root's PATH has; the app itself runs as root.
    (PATH="$PATH:/usr/local/sbin:/usr/sbin:/sbin"; command -v cryptsetup >/dev/null 2>&1) || die "cryptsetup not found"

    say "installing to $LIB_DIR and $BIN"
    $SUDO mkdir -p "$LIB_DIR"
    $SUDO rm -rf "$LIB_DIR/venv" "$LIB_DIR/cryptic_vaults.py"   # left by the Python version
    $SUDO install -m 755 "$WORK/x/cryptic-vaults" "$LIB_DIR/cryptic-vaults"
    $SUDO ln -sf "$LIB_DIR/cryptic-vaults" "$BIN"

    say "installed Cryptic Vaults $VERSION — type  cryptic-vaults  to start"
}

main() {
    parse_args "$@"
    detect_system
    if [ "$MODE" = uninstall ]; then do_uninstall; exit 0; fi
    preflight
    WORK=$(mktemp -d) || die "mktemp failed"
    trap cleanup EXIT
    trap 'exit 130' INT TERM
    download_and_verify
    unpack_and_check
    if [ "$OS" = macos ]; then install_macos; else install_linux; fi
}

main "$@"
