# Governance

This page says who maintains ZetaSDR, how decisions are made, and how the project continues
without its maintainer.

## Who maintains ZetaSDR

One maintainer today: Sage Grigull ([ciphernaut](https://github.com/ciphernaut)). The maintainer
owns the repository, the releases and the decisions below.

## How decisions are made

The maintainer decides. Larger changes are written down first as a design note in
[docs/superpowers](docs/superpowers/): a specification and an implementation plan. So the reasons
are public, and a later change can be judged against them. Those notes are kept as written. The
user pages in [docs/](docs/README.md) and [OPERATING.md](OPERATING.md) describe the current
behaviour.

## Feedback and gists

At this stage ZetaSDR takes feedback and gists, not pull requests (see
[CONTRIBUTING.md](CONTRIBUTING.md)). The maintainer reads each issue opened with the Feedback or
Gist form. The maintainer can adopt a gist whole or in part, in a commit of their own. That commit
credits the author with a `Suggested-by:` line. A gist that is not adopted is still read.

Open work the maintainer has taken up is in [TODO.md](TODO.md) and [ROADMAP.md](ROADMAP.md).
Security reports go privately, as [SECURITY.md](SECURITY.md) describes. Everyone follows the
[Code of Conduct](CODE_OF_CONDUCT.md).

Pull requests open after 1.0.0. Until then the process above is the whole process.

## Becoming a maintainer

There is no fixed route yet. A contributor first sends several adopted gists, and later pull
requests. Their work shows that they understand the design and the project's rules. Those rules are one
unit per field, unknown reported as unknown, and the operator's ownership of jobs. The maintainer can then
invite them to review, and then to merge. Maintainers are added by the existing maintainer, in a
public note in this file.

## If the maintainer is unavailable

The code is Apache-2.0 ([docs/reference/licensing.md](docs/reference/licensing.md)) and the design
history is public. So anyone can fork and continue the project without asking. The build, the
checks and the generated documents are all in the repository. A build and its checks need no
private service. If a second maintainer exists by then, they continue the project under this file.
If not, a fork carries it on.
