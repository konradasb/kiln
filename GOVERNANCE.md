# Governance

This document defines who decides about Kiln, and how a contributor becomes a maintainer.

## Maintainers

| Maintainer | Area |
|---|---|
| [Konradas Bunikis](https://github.com/konradasb) | all |

A maintainer reviews and merges pull requests, publishes releases, and handles vulnerability reports
and violations of the [code of conduct](CODE_OF_CONDUCT.md). [CODEOWNERS](.github/CODEOWNERS)
requests their review for each pull request.

## Decisions

- **Fixes and small changes** need the approval of one maintainer in a pull request.
- **Features, and changes of an interface or a file format,** start with an issue or a
  [discussion](https://github.com/konradasb/kiln/discussions/categories/ideas), so that users can
  comment before the code exists.
- **Changes of the design** need a [decision record](docs/decisions) with the reasons, the
  measurements and the rejected alternatives. The record is part of the pull request.
- **Disagreements** are resolved by technical arguments and measurements. If there is no agreement,
  the maintainers decide by majority. With one maintainer, that person decides.

Design decisions are recorded in the repository. A result from Slack or a private conversation
counts only after it is in an issue, a discussion or a pull request.

## New maintainers

Contributors become maintainers by invitation. The existing maintainers look for:

- several merged contributions that needed little correction;
- helpful reviews of the pull requests of others;
- knowledge of at least one area, such as a device, an architecture or an SDK;
- careful treatment of security, because guests are untrusted.

Anyone can propose a contributor, also themselves. A maintainer can resign at any time. After a year
without activity, the others can remove the maintainer from the list.

## Changes of this document

A change needs a pull request that is open for at least 14 days, and the approval of the majority of
the maintainers.
