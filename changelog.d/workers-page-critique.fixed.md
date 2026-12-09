- A failed worker launch now raises the alarm on the Workers page from the Active view; it
  was only read from a list that never contained failures. Switching a profile's harness no
  longer carries the previous harness's auth secret along, a new profile no longer reports
  an issue before anything was typed, and a relaunch that fails after a save is reported as
  a failed relaunch, not a failed save.
