# The image in which koppis run: Ubuntu with development tools and the agents, for amd64 and arm64. Your own layer
# builds on it (docs/image.md). It has no services and no user: koppi makes the user at each start.
# All that is not from the signed package sources of Ubuntu has a version and a checksum in `pins`.
FROM docker.io/library/ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd

# The day of the build: packages are those of that day, and a second build on it is quick.
ARG KOPPI_DAY
ENV DEBIAN_FRONTEND=noninteractive
# In parts: while podman stores a layer, the disk holds it more than once.
RUN echo "packages of $KOPPI_DAY" \
    && apt-get update && apt-get upgrade -y && apt-get install -y \
      systemd systemd-sysv dbus dbus-user-session libpam-systemd \
      sudo locales tzdata passwd util-linux libcap2-bin uidmap podman \
      zsh bash-completion man-db less vim nano tmux file procps psmisc lsof strace \
      ca-certificates curl fontconfig wget openssh-client rsync git git-lfs jq ripgrep fd-find tree \
      unzip zip zstd xz-utils bzip2 bc \
      iproute2 iputils-ping dnsutils netcat-openbsd \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y \
      build-essential pkg-config cmake ninja-build libssl-dev \
      python3 python3-venv python3-pip pipx sqlite3 \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y clang lld gdb \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y nodejs npm golang-go rustup \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y ffmpeg imagemagick poppler-utils \
    && apt-get clean && rm -rf /var/lib/apt/lists/*

RUN sed -i 's/^# *\(en_US.UTF-8\|fi_FI.UTF-8\)/\1/' /etc/locale.gen && locale-gen
# The agents do not update themselves: a new build does (update-pins).
ENV LANG=en_US.UTF-8 DISABLE_AUTOUPDATER=1

# The rustup of Ubuntu comes without a Rust, and the home of a koppi begins empty. This one is of the day of the
# build, as the packages are, and rustup checks what it downloads.
# It gives up on a slow network, so it gets more than one try. The user of a koppi can add targets to it.
ENV RUSTUP_HOME=/usr/local/lib/rustup
RUN echo "Rust of $KOPPI_DAY" \
    && export CARGO_HOME=/tmp/cargo \
    && add() { rustup toolchain install stable --profile minimal --component clippy,rustfmt,rust-src; } \
    && { add || add || add; } \
    && rustup default stable && rm -rf /tmp/cargo && chmod -R a+rwX "$RUSTUP_HOME"

COPY pins fetch /usr/local/lib/koppi/
RUN cd /usr/local/lib/koppi && ./fetch pins claude /usr/local/bin/claude && chmod 755 /usr/local/bin/claude \
    && ./fetch pins codex /tmp/codex.tar.gz && mkdir /usr/local/lib/codex \
    && tar -xzf /tmp/codex.tar.gz -C /usr/local/lib/codex --no-same-owner && rm /tmp/codex.tar.gz \
    && ln -s ../lib/codex/bin/codex /usr/local/bin/codex \
    && claude --version && codex --version && setcap -h 2>&1 | grep -q usage

RUN userdel -r ubuntu 2>/dev/null || true

# For `systemd = true`. These units need a real machine, or rights that a container does not have (man-db), and /tmp is that
# of podman, with the directory in it that the computer has too.
RUN systemctl mask systemd-udevd.service systemd-udevd-kernel.socket \
      systemd-udevd-control.socket systemd-modules-load.service sys-kernel-debug.mount \
      sys-kernel-tracing.mount systemd-resolved.service systemd-networkd.service \
      systemd-networkd-wait-online.service getty.target console-getty.service man-db.timer tmp.mount \
    && systemctl --global mask podman.socket podman-restart.service podman-auto-update.timer \
    && systemctl set-default multi-user.target
LABEL koppi.systemd=1
CMD ["/usr/bin/zsh"]
