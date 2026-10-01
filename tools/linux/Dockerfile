# Linux verification image for Tern's Wayland client: the pinned nightly
# toolchain, a headless Weston to run windows on, Mesa's software Vulkan
# (lavapipe) and GL (llvmpipe) so wgpu renders without a GPU, xkbcommon,
# and the shell Tern starts by default. The web view engines are the
# runtime libraries only (the host loads them at run time): WPE WebKit with
# WPEBackend-fdo, and WebKitGTK 4.1 (the fallback). Sway, wlrctl and grim
# drive web views with real seat input (headless Weston has no seat).
#
# The build context only needs rust-toolchain.toml; tools/linux/verify.sh
# builds the image from a context holding just that and runs it.
FROM debian:trixie

ENV DEBIAN_FRONTEND=noninteractive \
	LANG=C.UTF-8 \
	RUSTUP_HOME=/usr/local/rustup \
	CARGO_HOME=/usr/local/cargo \
	PATH=/usr/local/cargo/bin:$PATH

RUN apt-get update && apt-get install -y --no-install-recommends \
		build-essential \
		ca-certificates \
		curl \
		git \
		libssl-dev \
		pkg-config \
		weston \
		libwayland-client0 \
		libwayland-cursor0 \
		libxkbcommon0 \
		xkb-data \
		mesa-vulkan-drivers \
		libvulkan1 \
		vulkan-tools \
		libegl1 \
		libegl-mesa0 \
		libgl1-mesa-dri \
		adwaita-icon-theme \
		fonts-dejavu-core \
		zsh \
		socat \
		procps \
		libwpewebkit-2.0-1 \
		libwpebackend-fdo-1.0-1 \
		libwebkit2gtk-4.1-0 \
		sway \
		wlrctl \
		grim \
	&& rm -rf /var/lib/apt/lists/*

RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none

# The toolchain rust-toolchain.toml pins, installed once into the image.
COPY rust-toolchain.toml /opt/toolchain/rust-toolchain.toml
RUN cd /opt/toolchain && rustup toolchain install && rustup show active-toolchain

WORKDIR /src
