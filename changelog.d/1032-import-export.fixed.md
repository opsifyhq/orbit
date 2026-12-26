- An export keeps text that mentions a URL, a Kubernetes connection's public certificate and
  tool rules whose tool name looks like a credential. It leaves out triggers of agents that
  the caller may not see.
- A dry run of an import refuses what the import would refuse, reports a connection id it
  cannot resolve and an error in a Markdown header.
- An agent that is imported together with its trigger runs its schedule once.
- A skill imported from a file keeps its name and description, and an update from its own
  export keeps its other files. A second `SKILL.md` among a skill's files is refused.
- The OpenCode import says what happens with a model name that has no provider.
