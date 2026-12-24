- **Change review** and **Installation default harness** in Settings show an error with
  **Try again** when the setting could not be read. They showed "off" and "No default", and
  the next click stored that (#997).
- Unsaved edits to the sign-in group mappings, the sign-in settings and the auto mode
  settings stay when the page reads the settings again, for example after the network was
  gone for a moment (#997).
- **Reset** in the auto mode settings puts the stored values back. It did nothing when they
  had not changed on the server (#997).
