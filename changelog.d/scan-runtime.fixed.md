- Auto mode asks an OpenAI-compatible decision model for the JSON answer
  (`decision`, `risk`, `reason`) that ORBIT accepts. Before, the request asked for
  one word, so a model that followed it was always treated as invalid and the
  fallback applied.
- GitHub work sources without a credential send a `User-Agent` when they list
  issues, comment and change labels. GitHub refused these requests before.
