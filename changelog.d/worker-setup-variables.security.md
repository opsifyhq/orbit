- A variable that a worker setup takes from a connection or a stored secret is now accepted
  only from somebody who may use that connection or secret, as in a variable set. A variable
  that the setup already has does not stop another change to it.
- Saving a worker setup with a value for one of the `ORBIT_OUTBOUND_*` variables is refused.
  Such a setup would not start: they are set on the launcher.
