# Maintainer: Epiczhul <76625941+Epiczhul@users.noreply.github.com>
# Set this to the GitHub organisation or user that hosts the Torx repositories.
_gh_org=Torx-DE
pkgname=screw-git
pkgver=0.1.0.r0.g0000000
pkgrel=1
pkgdesc='Screw: the Torx terminal emulator'
arch=(x86_64 aarch64)
url="https://github.com/${_gh_org}/screw"
license=(GPL3)
depends=(libxkbcommon wayland ttf-dejavu)
makedepends=(git cargo pkgconf)
provides=(screw)
conflicts=(screw)
source=("screw::git+https://github.com/${_gh_org}/screw.git"
        "torx-libs::git+https://github.com/${_gh_org}/torx-libs.git")
sha256sums=(SKIP SKIP)

pkgver() {
    cd "$srcdir/screw"
    git describe --long --tags --abbrev=7 2>/dev/null | sed 's/^v//;s/\([^-]*-g\)/r\1/;s/-/./g' ||
        printf '0.1.0.r%s.g%s' "$(git rev-list --count HEAD)" "$(git rev-parse --short=7 HEAD)"
}

prepare() {
    cd "$srcdir/screw"
    export RUSTUP_TOOLCHAIN=stable
    cargo fetch --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
    cd "$srcdir/screw"
    export RUSTUP_TOOLCHAIN=stable CARGO_TARGET_DIR=target
    cargo build --release --offline
}

package() {
    cd "$srcdir/screw"
    install -Dm755 target/release/screw        -t "$pkgdir/usr/bin/"
    install -Dm644 data/screw.desktop          -t "$pkgdir/usr/share/applications/"
    install -Dm644 LICENSE                     -t "$pkgdir/usr/share/licenses/$pkgname/"
}
