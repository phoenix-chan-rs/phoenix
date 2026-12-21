# Third-party notices

Phoenix is licensed under the MIT License (see [LICENSE](LICENSE)). It incorporates or ships with third-party software and reference designs subject to the notices below.

---

## 4chan XT

Phoenix's settings dialog (`crates/phoenix-gui/src/settings_modal.rs`,
`crates/phoenix-gui/src/settings_model.rs`, `crates/app-core/src/xt_config.rs`) reproduces the option names, descriptions, defaults, and
layout of 4chan XT's settings (`src/config/Config.js`,
`src/General/Settings.tsx`, `src/General/Settings/*.html`, `src/css/style.css`),
and the built-in archive list in `crates/app-core/src/xt_config.rs` / `crates/archive` is a snapshot of the archive list XT loads from
https://4chenz.github.io/archives.json/archives.json.

Source: https://github.com/TuxedoTako/4chan-xt (branch `project-XT`).
4chan XT is licensed under the MIT license; its notice follows.

```
4chan XT

Licensed under the MIT license.
https://github.com/TuxedoTako/4chan-xt/blob/project-XT/LICENSE

4chan X Copyright © 2009-2023 ccd0
https://github.com/ccd0/4chan-x
Appchan X Copyright © 2013-2016 Zixaphir <zixaphirmoxphar@gmail.com>
http://zixaphir.github.io/appchan-x/
4chan x Copyright © 2009-2011 James Campos <james.r.campos@gmail.com>
https://github.com/aeosynth/4chan-x
4chan x Copyright © 2012-2014 Nicolas Stepien <stepien.nicolas@gmail.com>
https://4chan-x.just-believe.in/
4chan x Copyright © 2013-2014 Jordan Bates <saudrapsmann@gmail.com>
http://seaweedchan.github.io/4chan-x/
4chan x Copyright © 2012-2013 ihavenoface
http://ihavenoface.github.io/4chan-x/
4chan SS Copyright © 2011-2013 Ahodesuka
https://github.com/ahodesuka/4chan-Style-Script/

Permission is hereby granted, free of charge, to any person
obtaining a copy of this software and associated documentation
files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use,
copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.
THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES
OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.

Contributors: aeosynth, mayhemydg, noface, !K.WeEabo0o, blaise,
that4chanwolf, desuwa, seaweed, e000, ahodesuka, Shou, ferongr, xat,
Ongpot, thisisanon, Anonymous, Seiba, herpaderpderp, WakiMiko,
btmcsweeney, AppleBloom, detharonil, TuxedoTako.
```

---

## libmpv (mpv / FFmpeg)

Phoenix loads `libmpv-2.dll` dynamically at runtime (`crates/media-engine/src/video/libmpv.rs`) for inline and gallery video playback. The binary is **not** committed to this repository; `scripts/fetch-libmpv.ps1` downloads a pinned, SHA-256-verified Windows x64 build from `shinchiro/mpv-winbuild-cmake`, which `scripts/package.ps1` bundles alongside `phoenix.exe` in Windows release packages.

- **mpv:** licensed under GPLv2 or later (with LGPLv2.1+ option when built without GPL dependencies) — https://github.com/mpv-player/mpv
- **FFmpeg:** licensed under GPLv2+ / LGPLv2.1+ depending on build configuration — https://ffmpeg.org/
- **Windows build recipes & sources:** https://github.com/shinchiro/mpv-winbuild-cmake (release `20261210`, `mpv-dev-x86_64-20261210-git-afd386480c.7z`)

Because `shinchiro/mpv-winbuild-cmake` builds include GPL-enabled FFmpeg/mpv components, redistributed binary packages that bundle `libmpv-2.dll` are subject to the GNU General Public License (GPLv2 or later) for the bundled `libmpv-2.dll` component.

---

## GPUI and Rust Dependencies

- **GPUI** (`gpui`, `gpui_platform`) — Copyright © Zed Industries, Inc., licensed under the Apache License, Version 2.0 (https://github.com/zed-industries/zed).
- **Other Rust crates** (including `tokio`, `reqwest`, `rusqlite`, `image`, `wry`, `windows`, `regex`, `fancy-regex`, `serde`, `libloading`, and their transitive dependencies) are declared in `Cargo.toml` and pinned in `Cargo.lock` under their respective open-source licenses (MIT, Apache-2.0, BSD, MPL-2.0, ISC, Zlib).
