# Game captures and reproduction evidence

These files describe recorded runs, supplied presentation images and targeted
probes from different revisions. They are not an installation guide, a current
compatibility certification or a guarantee of a full playthrough. Commands and
patch references inside a report belong to that report's revision; use the
current [build guide](../docs/BUILD.md) and [settings reference](../docs/OPTIONS.md)
for new runs. Do not use old fixture patches as production fixes.

Some older notes omit an exact commit, date or hardware identity. That omission
limits the claim; it is not filled in by the date of this index. Image-only
assets under `games` are presentation references unless a run report establishes
more. Original reports are retained and their direct links remain usable.

The [capture alias manifest](capture-aliases.tsv) records byte-for-byte copies
archived during cleanup, including the original paths of the Helicopter
scheduled capture sequence. To verify the retained files and recreate the
archived paths in a new directory, run this from the repository root.

```text
python proof/restore-capture-series.py --aliases proof/capture-aliases.tsv restored-proof
```

Individual reports describe restoration for their numbered capture manifests.
In a numbered manifest, a bare name in the `canonical` column is relative to
the manifest directory. A path containing `/` identifies a retained file
relative to `proof/`, allowing sequences to share byte-identical frames.
Run `python proof/restore-capture-series.py --verify-all` to check all retained
sources and hashes without creating copies.

| Report | Subject |
| --- | --- |
| [agaju-windows-mobile/README.md](agaju-windows-mobile/README.md) | Agaju — The Sacred Path of Treasure (Windows Mobile) proof |
| [alien-hominid-gizmondo/README.md](alien-hominid-gizmondo/README.md) | Alien Hominid (Gizmondo) proof |
| [android-loading-spinner.md](android-loading-spinner.md) | Android loading spinner regression proof |
| [arvale-windows-mobile/README.md](arvale-windows-mobile/README.md) | Arvale Windows Mobile proof |
| [asphalt2-3d/audio-verification.md](asphalt2-3d/audio-verification.md) | Asphalt 2 3D audio verification |
| [asphalt4-wvga/README.md](asphalt4-wvga/README.md) | Asphalt 4 WVGA proof |
| [ball-busters-gizmondo/README.md](ball-busters-gizmondo/README.md) | Ball Busters (Gizmondo, EN beta) proof |
| [big-range-hunting3-windows-mobile/README.md](big-range-hunting3-windows-mobile/README.md) | Big Range Hunting 3D — Windows Mobile proof |
| [bubble-trouble-windows-mobile/README.md](bubble-trouble-windows-mobile/README.md) | Bubble Trouble — Windows Mobile proof |
| [chopper-fight-windows-mobile/README.md](chopper-fight-windows-mobile/README.md) | Chopper Fight 1.1 — Windows Mobile |
| [cod2-gles/README.md](cod2-gles/README.md) | Call of Duty 2 (Windows Mobile): OpenGL ES proof |
| [cops-and-robbers-windows-mobile/README.md](cops-and-robbers-windows-mobile/README.md) | Cops & Robbers — Windows Mobile startup and gameplay proof |
| [cops-and-robbers-windows-mobile/logs/test-results.md](cops-and-robbers-windows-mobile/logs/test-results.md) | Test results — Cops & Robbers / Windows Mobile |
| [core-explorer/README.md](core-explorer/README.md) | Core Explorer / SmartBall2 proof |
| [cybersaurus-windows-mobile/README.md](cybersaurus-windows-mobile/README.md) | Cybersaurus Windows Mobile proof |
| [doubleskill-windows-mobile/README.md](doubleskill-windows-mobile/README.md) | DoubleSkill — Windows Mobile |
| [helicopter-windows-mobile/README.md](helicopter-windows-mobile/README.md) | Helicopter Windows Mobile proof |
| [hotfield-windows-mobile/README.md](hotfield-windows-mobile/README.md) | Dungeon and Hero — Windows Mobile proof |
| [jumpyball/README.md](jumpyball/README.md) | JumpyBall (PocketNew): sound |
| [metalstrike-windows-mobile/README.md](metalstrike-windows-mobile/README.md) | MetalStrike Windows Mobile diagnostic proof |
| [minesweeper.md](minesweeper.md) | MineSweeper Windows Mobile rendering proof |
| [mini-dogfight-windows-mobile/README.md](mini-dogfight-windows-mobile/README.md) | Mini-Dogfight 1.5 — Windows Mobile |
| [pacman/README.md](pacman/README.md) | Native ARM Windows Mobile rendering proof |
| [performance/asphalt4-wvga/README.md](performance/asphalt4-wvga/README.md) | Asphalt 4 WVGA performance capture |
| [performance/cod2-renderer-build/README.md](performance/cod2-renderer-build/README.md) | Call of Duty 2 renderer-build selection |
| [rayman-ultimate/README.md](rayman-ultimate/README.md) | Rayman Ultimate (Windows Mobile) proof |
| [requested-games-smoke.md](requested-games-smoke.md) | Requested CAB support smoke matrix |
| [resident-evil-uprising/README.md](resident-evil-uprising/README.md) | Resident Evil Uprising — Windows Mobile proof |
| [rushhour-windows-mobile/README.md](rushhour-windows-mobile/README.md) | RushHour WM5 — Windows Mobile compatibility report |
| [save-system/README.md](save-system/README.md) | Save-system verification |
| [skyforce/README.md](skyforce/README.md) | Sky Force proof |
| [sticky-balls-gizmondo/README.md](sticky-balls-gizmondo/README.md) | Sticky Balls (Gizmondo) proof |
| [street-duel-windows-mobile/README.md](street-duel-windows-mobile/README.md) | Street Duel — Windows Mobile proof |
| [tank-ace-1944/README.md](tank-ace-1944/README.md) | Tank Ace 1944 rendering proof |
| [the-mark-windows-mobile/README.md](the-mark-windows-mobile/README.md) | The Mark — Windows Mobile proof |
| [the-quest-windows-mobile/README.md](the-quest-windows-mobile/README.md) | The Quest — Windows Mobile proof |
| [thps2-windows-mobile/README.md](thps2-windows-mobile/README.md) | THPS2 — Intel 2700G projected depth and visibility |
| [tower-bloxx-windows-mobile/README.md](tower-bloxx-windows-mobile/README.md) | Tower Bloxx (Digital Chocolate) — Windows Mobile |
| [toygolf/README.md](toygolf/README.md) | Toy Golf (Fathammer): boot to main menu |
| [valien-attack-windows-mobile/README.md](valien-attack-windows-mobile/README.md) | vAlienAttack (Windows Mobile) — compatibility report |
| [worms-world-party-windows-mobile/README.md](worms-world-party-windows-mobile/README.md) | Worms World Party — Windows Mobile proof |
| [xtrakt-gles/README.md](xtrakt-gles/README.md) | Xtrakt (Xperia X1): OpenGL ES proof |
| [zenonia-windows-mobile/README.md](zenonia-windows-mobile/README.md) | Zenonia 1.6 Windows Mobile proof |
| [zuma/README.md](zuma/README.md) | Zuma (Pocket PC) proof — `Sleep` delivers `waveOut` buffer completions |

See also [dated technical validation](../docs/testing/README.md) and the
[reported compatibility catalogue](../docs/COMPATIBILITY.md). Proprietary game
assets and system runtimes are not distributed by these reports.
