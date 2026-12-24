- A Git write of a scheduled or triggered run is checked against the person the run acts
  for, as its credentials are. It was checked against the owner of the agent, so it was
  refused when that person had left or could not use the connection (#997).
- A helper of a native team that has connections of its own can propose a commit, push or
  pull request with them. Every such proposal was refused as "no longer matches" (#997).
