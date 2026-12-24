---
version: alpha
name: vault-keyring
description: >-
  The visual identity of vault-keyring: a key ring that carries two keys and a vault, drawn in ink with one brass accent on the vault's wheel. Colour tokens without a suffix are the light theme; tokens with `-dark` are the dark theme.
colors:
  primary: "#A66A00"
  primary-dark: "#F2B33D"
  ink: "#15191F"
  ink-dark: "#E8ECF1"
  paper: "#F4F6F8"
  paper-dark: "#0F1216"
  text-2: "#3D4654"
  text-2-dark: "#A3ADBA"
typography:
  wordmark:
    fontFamily: Geist Mono
    fontSize: 72px
    fontWeight: 600
    lineHeight: 1
    letterSpacing: -0.04em
  tagline:
    fontFamily: Geist
    fontSize: 38px
    fontWeight: 500
    lineHeight: 1.3
rounded:
  none: 0px
  tile: 200px
  full: 9999px
spacing:
  grid: 1024px
  stroke: 40px
  gap: 16px
  stroke-tile: 80px
  social-mark: 480px
  social-mark-x: 60px
  social-mark-y: 75px
  social-text-x: 600px
  social-wordmark-baseline: 268px
  social-accent-bar-y: 304px
  social-tagline-baseline: 380px
components:
  mark:
    textColor: "{colors.ink}"
    size: "{spacing.grid}"
  mark-dark:
    textColor: "{colors.ink-dark}"
    size: "{spacing.grid}"
  mark-wheel:
    textColor: "{colors.primary}"
  mark-wheel-dark:
    textColor: "{colors.primary-dark}"
  favicon:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.tile}"
    size: "{spacing.grid}"
  favicon-wheel:
    backgroundColor: "{colors.primary-dark}"
  social-image:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    width: 1200px
    height: 630px
  social-preview:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    width: 1280px
    height: 640px
  social-preview-dark:
    backgroundColor: "{colors.paper-dark}"
    textColor: "{colors.ink-dark}"
    width: 1280px
    height: 640px
  social-tagline:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.text-2}"
    typography: "{typography.tagline}"
  social-tagline-dark:
    backgroundColor: "{colors.paper-dark}"
    textColor: "{colors.text-2-dark}"
    typography: "{typography.tagline}"
  accent-bar:
    backgroundColor: "{colors.primary}"
    rounded: "{rounded.full}"
    width: 104px
    height: 10px
  accent-bar-dark:
    backgroundColor: "{colors.primary-dark}"
    rounded: "{rounded.full}"
    width: 104px
    height: 10px
---

# vault-keyring design system

vault-keyring has no interface of its own, so its design system is its brand: the mark, the favicon and the social images. The tokens above are the normative values. `task brand` runs [scripts/brand/generate.mjs](scripts/brand/generate.mjs), which reads them and writes every asset. Change a token or the generator, then run `task brand`. Do not edit the assets by hand.

## Overview

The mark shows what vault-keyring does. A key ring carries two keys, and the vault that keeps them hangs from the same ring.

- **Plain and technical.** Line work of one weight, with no gradients and no shadows.
- **One accent.** Brass marks the wheel that opens the vault, and nothing else in the mark.
- **Light and dark.** The logo has a light and a dark form. The favicon sits on an ink tile, so one favicon reads on both browser themes.

## Colors

| Token | Use |
| --- | --- |
| `ink` | The line work of the mark, the wordmark, and the tile of the favicon. |
| `paper` | The background of the social images. The logo itself has no background. |
| `text-2` | The tagline. |
| `primary` | The vault's wheel, and the accent bar under the wordmark. |

`primary` on `paper` meets the 3:1 that graphics need. Do not set text in it.

## Typography

Geist Mono sets the wordmark and Geist sets the tagline. The name `vault-keyring` is always lower case and in monospace, because it is the command a reader types.

## Layout

The mark is drawn on a `grid` of 1024 by 1024 units, the `viewBox` of every square asset. The generator holds the shapes. The social images share one artboard of 1200 by 630, and the `social-preview` canvas, which has the size GitHub asks for, centres it.

## Elevation & Depth

The mark is flat. Where one part passes over another, the part behind stops a `gap` short of it. The ring passes over the front key's bow and through its hole, and through the eyelet of the vault.

## Shapes

Lines are `stroke` wide in the logo and `stroke-tile` wide in the favicon, with round joins.

## Components

- **Logo.** `docs/user/assets/logo.svg` and `logo-dark.svg`, on a transparent background.
- **Favicon.** `docs/user/assets/favicon.svg`: the ring, one key and the vault, with a dot for the wheel, so that it reads at 16 pixels.
- **Social image.** `docs/user/assets/social-image.png`, which wyrd.foo shows when a page is shared.
- **Diagram.** `docs/user/assets/stores.png`, the picture in the documentation of private and shared stores. The accent marks what is shared.
- **Social preview.** `docs/brand/social-preview.png` and `social-preview-dark.png`, for the social preview in the repository's GitHub settings. GitHub takes one image, uploaded by hand.

## Do's and Don'ts

- Do use the dark logo on a dark background, and the favicon where the background is not known.
- Do use the favicon's form below 64 pixels. The logo's line work closes up there.
- Don't add a second accent, a shadow or a gradient.
- Don't stretch, rotate or recolour the mark outside these tokens.
