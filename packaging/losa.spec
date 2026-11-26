Name:           losa
Version:        %{_version}
Release:        1%{?dist}
Summary:        Losa (Liduma On Screen Annotator) — fast Linux on-screen annotator

License:        MIT
URL:            https://github.com/Liduma-Development/Liduma-On-Screen-Annotator
Requires:       libxkbcommon, dbus-libs

%description
Losa is a fast, lightweight Linux on-screen annotator written in Rust
for Wayland and X11 with an under-cursor dot pointer, system theme
integration, instant whole-shape eraser, system tray, and TUI.

%install
mkdir -p %{buildroot}%{_bindir}
mkdir -p %{buildroot}%{_datadir}/applications
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/512x512/apps
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/scalable/apps
install -Dm755 %{_sourcedir}/losa %{buildroot}%{_bindir}/losa
install -Dm644 %{_sourcedir}/losa.desktop %{buildroot}%{_datadir}/applications/losa.desktop
install -Dm644 %{_sourcedir}/losa-logo.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/losa.png
install -Dm644 %{_sourcedir}/losa-logo.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/losa.svg

%files
%{_bindir}/losa
%{_datadir}/applications/losa.desktop
%{_datadir}/icons/hicolor/512x512/apps/losa.png
%{_datadir}/icons/hicolor/scalable/apps/losa.svg

%post
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || true
fi

%postun
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || true
fi
