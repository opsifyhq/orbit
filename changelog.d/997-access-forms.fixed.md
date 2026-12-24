- **Access control** in a form shows an error with **Try again** when the current access or
  the license could not be read. It showed "Everyone in the organization", also for a
  private item, and dropped a choice made there (#997).
- The form for something new no longer shows **Save access** and "Saved." before the item
  exists (#997).
- After renaming a custom role, the question before deleting it counts the people who have it.
  It said that nobody did until the page was loaded again (#997).
- **Change access** for several items updates every page that shows them, also the list of
  worker setups. Moving many items to an access team reads each list once in place of once
  per item (#997).
- **People** no longer offers to change your own role, which the API always refuses (#997).
- A model provider in an access team's **Resources** opens that provider, and a worker setup on
  a person's page opens that setup. They opened the lists (#997).
- **Change access** on Worker variables changes only the selected sets that are on screen. Sets
  selected under another filter were changed too (#997).
- **Select all** on Worker variables and on Agent teams shows only to roles that can change
  access. The API refused the others (#997).
