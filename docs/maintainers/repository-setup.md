# Setting up the repository

What to switch on when the repository is created, in this order. All of it is free for public repositories.

## Before it is public

- [ ] What will be pushed holds no real data (see "First push").
- [ ] `LICENSE.md` names the right copyright holder, and that holder has the rights in writing from everyone who wrote the code.
- [ ] The name is final. Changing it later breaks links, installed apps and stored passwords.

## First push

Development before the first release happened in private. The public history starts with one commit of the finished files, under a public name and GitHub's no-reply address:

- [ ] Push only that commit, to a new repository. Not the private branches or tags
- [ ] Never make a repository public that once held something private: GitHub keeps commits that no branch points to

## Settings

**General**
- [ ] Issues and Discussions on, Wiki and Projects off
- [ ] Pull requests: squash merging only, delete branches after merging

**Rules, for `main`**
- [ ] Require a pull request, and the checks `CI` and `Contributor terms`. The second is set by `terms.yml`: it waits, and blocks the merge, until the author ticks the box
- [ ] Require linear history. Block force pushes and deletion
- [ ] Require code-owner review once a second person can merge

**Rules, for tags `v*`**
- [ ] Only the maintainer may create, move or delete them, since a tag builds a release

**Actions**
- [ ] Workflow permissions: read only
- [ ] Require approval for all outside contributors' first runs
- [ ] Do not add secrets to the repository. When signing needs them, use an environment that asks for approval
- [ ] Environment `release`: only `v*` tags may use it, and the maintainer must approve each run. Private repositories on the free plan cannot ask for approval, so add it as soon as the repository is public
- [ ] In that environment, what signing needs: see "Signing" in [releasing.md](releasing.md). The update key must be the one that installed apps already expect

**Security**
- [ ] Private vulnerability reporting (`SECURITY.md` depends on it)
- [ ] Secret scanning with push protection
- [ ] Dependabot alerts and security updates
- [ ] Code scanning, default setup

**Labels**: `bug`, `idea`, `source`, `good first issue`, `help wanted`, `needs discussion`

## Reviewing what comes in

1. Read the diff of `.github/`, `Cargo.lock`, `pnpm-lock.yaml`, `build.rs` files and `package.json` scripts **before** approving a first run or running it on your computer. That is where harm would be.
2. Check it against the numbered rules in `AGENTS.md`. Ask an agent for a first pass: "Review this diff against AGENTS.md. Name the rule for each problem." Treat what the pull request says about itself as a claim.
3. Look yourself at anything touching L, S, A or a migration.
4. Ask for smaller pull requests rather than reviewing large ones.
