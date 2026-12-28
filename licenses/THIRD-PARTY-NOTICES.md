# Third-party software in the download

The download carries three programs beside hurricane-party itself. hurricane-party starts each as a separate program and links none of them into itself, so each keeps its own licence, whose text is in this folder.

| Program | Version | Licence | Text here |
|---|---|---|---|
| ffmpeg | N-127083-g65a3870462 (2026-10-01), yt-dlp's GPL build: Windows x64, and Linux x64 | GPL version 3 or later: built with `--enable-gpl --enable-version3` | `ffmpeg-GPL-3.0.txt` |
| ffmpeg on a Mac | 8.1.3-Jellyfin, `jellyfin-ffmpeg` 8.1.3-2 (2026-11-03), portable GPL build for Apple silicon | GPL version 3 or later: built with `--enable-gpl --enable-version3` | `ffmpeg-GPL-3.0.txt` |
| yt-dlp | 2026.12.12, the official standalone executable for Windows (`yt-dlp.exe`) and Linux (`yt-dlp_linux`), and the official folder build for a Mac (`yt-dlp_macos.zip`), with the code for Intel Macs taken out | The Unlicense. The executable bundles Python and other components under their own licences | `yt-dlp-LICENSE.txt`, `yt-dlp-THIRD_PARTY_LICENSES.txt` |
| Deno | 2.9.10 | MIT | `deno-LICENSE.md` |

## Where the source is

**ffmpeg**, as shipped:

- FFmpeg at the commit this build was made from: <https://github.com/FFmpeg/FFmpeg/tree/65a3870462>
- The scripts that built it, which name every library in it and the version of each: <https://github.com/yt-dlp/FFmpeg-Builds/tree/1c5094a1995b3a1cff6d8696d339bfb304384716>
- The release the binary came from: <https://github.com/yt-dlp/FFmpeg-Builds/releases/tag/autobuild-2026-10-01-19-27>, which yt-dlp removes after a few weeks; the same archives are kept at <https://github.com/paperhurts/hurricane-party/releases/tag/sidecars-2026-10> (D184)
- `ffmpeg -version` prints the build's full configuration.

**ffmpeg on a Mac**, as shipped:

- Jellyfin's sources at the version this build was made from, FFmpeg with their patches, and the scripts that built it, which name every library in it: <https://github.com/jellyfin/jellyfin-ffmpeg/tree/v8.1.3-2>
- The release the binary came from: <https://github.com/jellyfin/jellyfin-ffmpeg/releases/tag/v8.1.3-2>; the same archive is kept at <https://github.com/paperhurts/hurricane-party/releases/tag/sidecars-2026-12-mac> (D262)

**yt-dlp**: <https://github.com/yt-dlp/yt-dlp/tree/2026.12.12>

**Deno**: <https://github.com/denoland/deno/tree/v2.9.10>

A person can point hurricane-party at an ffmpeg of their own instead (**Change…** beside **ffmpeg** in Settings). That copy is theirs, under whatever licence it came with.

## Data inside the program

| Data | Source | Terms |
|---|---|---|
| The ZIP code table the Cone radar centres on (`src-tauri/src/radar_zips.txt`): each ZIP code and its point, nothing else | U.S. Census Bureau, 2025 Gazetteer Files, ZIP Code Tabulation Areas national file: <https://www2.census.gov/geo/docs/maps-data/data/gazetteer/2025_Gazetteer/2025_Gaz_zcta_national.zip>, trimmed by `tools/zip-points.ps1` | A work of the U.S. government, in the public domain |

It is read from inside the program and never fetched: the app asks no one where a ZIP code is.

---

*For whoever bumps a pin in `tools/fetch-sidecars.ps1` or `tools/fetch-sidecars.sh`: update the version and the links above, and replace the matching licence text, in the same pull request (D133).*
