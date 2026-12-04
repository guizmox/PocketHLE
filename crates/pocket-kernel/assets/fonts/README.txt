Polices de remplacement embarquées dans PocketHLE

Arial / Helvetica -> Liberation Sans 2.1.5
Times New Roman / MS Serif -> Liberation Serif 2.1.5
Courier New / Courier -> Liberation Mono 2.1.5
Tahoma / MS Sans Serif -> Wine Tahoma

Les variantes Liberation normale, grasse, italique et grasse italique
sont fournies sous licence SIL OFL 1.1. Provenance des binaires :
https://deb.debian.org/debian/pool/main/f/fonts-liberation/fonts-liberation_2.1.5-3_all.deb
Projet et sources : https://github.com/liberationfonts/liberation-fonts
Voir LICENSE-Liberation.txt. Fichiers originaux non modifiés.

Wine Tahoma normale et grasse : https://github.com/wine-mirror/wine/tree/master/fonts
Fichiers tahoma.ttf, tahomabd.ttf, tahoma.sfd, tahomabd.sfd.
Copyright (c) 2004 Larry Snyder; basé sur Bitstream Vera Sans,
Copyright (c) 2003 Bitstream, Inc. Voir les deux licences jointes.
Les sources SFD sont incluses. Pour reconstruire avec FontForge :
fontforge -lang=ff -c 'Open($1); Generate($2)' WineTahoma-Regular.sfd tahoma.ttf
fontforge -lang=ff -c 'Open($1); Generate($2)' WineTahoma-Bold.sfd tahomabd.ttf
Le rendu italique de Wine Tahoma est synthétisé par cisaillement.

Choix facultatif de polices externes : variable POCKETHLE_FONTS_DIR.
Noms reconnus : arial.ttf / arialbd.ttf / ariali.ttf / arialbi.ttf,
tahoma.ttf / tahomabd.ttf, times.ttf / timesbd.ttf / timesi.ttf / timesbi.ttf,
cour.ttf / courbd.ttf / couri.ttf / courbi.ttf.
Sans cette variable, les substitutions embarquées sont identiques sous
Windows et Android. Leurs métriques ne garantissent pas un rendu identique
au pixel près à WinCE. Le moteur utilise ab_glyph sans hinting TrueType.

Unicode fallback: GNU Unifont 16.0.04, original unmodified OTF.
Selected under SIL OFL 1.1; see LICENSE-Unifont.txt and the font name table
for copyright notices. Source and upstream binary:
https://ftp.gnu.org/gnu/unifont/unifont-16.0.04/
SHA-256: 0e3981ab552231b5a2a870f2b61741903a4bf25c23ef5aeb05fdced1b3c7af4d
Only missing glyphs use this fallback; existing ASCII stock text is unchanged.
This does not implement complex-script shaping.
