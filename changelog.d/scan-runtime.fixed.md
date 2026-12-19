- Auto mode asks an OpenAI-compatible decision model for the JSON answer
  (`decision`, `risk`, `reason`) that ORBIT accepts. Before, the request asked for
  one word, so a model that followed it was always treated as invalid and the
  fallback applied.
- GitHub work sources without a credential send a `User-Agent` when they list
  issues, comment and change labels. GitHub refused these requests before.
- A GitHub issue whose labels differ in case from the work source's labels (for
  example `Ready` and `ready`) is claimed instead of being marked unclear when an
  interrupted claim is checked again.
- The composer and self-learning model calls stop with "provider credential could
  not be read" when a provider's stored key cannot be decrypted, instead of calling
  the provider without a key.
- The Exchange connector's catalog description names sending, replying,
  forwarding, marking and moving mail, which it offers besides searching and
  reading.
