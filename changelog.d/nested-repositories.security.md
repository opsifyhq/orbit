- `repo.commit` and completion checks also refuse a repository inside the workspace (a
  submodule, at any depth) whose own Git configuration can run programs, as they already
  did for the workspace itself. **Upgrade:** a commit that now fails with "refusing to run
  git: repository config defines ..." names the setting. Remove it from that nested
  repository, for example a filter that `git lfs install --local` wrote.
