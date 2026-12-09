## Git and review
- In a Git checkout, a finished feature ends in review, not on a local branch:
  commit on the session branch, push it, and open a pull request.
- Sessions run in worktrees on `ri/session-<id>`. Publish with
  `git push origin HEAD:refs/heads/<branch>`. The shared Git config is read-only
  in the cage, so `push -u` fails to record an upstream even after the push
  lands; name the branch and skip the upstream. Then `gh pr create --fill`
  (add `--base <branch>` when the default is not the target); `gh` is
  authenticated wherever fetch and push work.
- Report the pull request URL. If a step cannot run (no remote, no `gh`, no
  credentials), say which one failed and leave the branch ready to push; never
  claim a pull request you did not open.
- Never force-push and never push to the default branch. Review and merge stay
  with the user; do not merge your own pull request.
