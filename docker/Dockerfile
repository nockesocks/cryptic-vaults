# Cryptic Vaults on macOS: the Linux tool and its disk tools, plus Samba to share mounts back to the Mac.
# Built by `cryptic-vaults-mac --build` with the app folder as context (docker/ and linux/cryptic-vaults in it).
FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        cryptsetup-bin util-linux fdisk udev \
        e2fsprogs btrfs-progs xfsprogs dosfstools exfatprogs exfat-fuse fuse3 ntfs-3g \
        samba samba-vfs-modules \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1000 -s /usr/sbin/nologin cryptic-vaults
COPY docker/smb.conf /etc/samba/smb.conf
COPY docker/entrypoint.sh /entrypoint.sh
COPY linux/cryptic-vaults /app/cryptic-vaults
RUN chmod 755 /app/cryptic-vaults
ENTRYPOINT ["/entrypoint.sh"]
