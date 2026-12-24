- The check of an import file (`dryRun=true`) also reports what saving a team or a worker
  setup would refuse: a wrong time limit, schedule, repository, work source or workflow, an
  unknown tool, a wrong number of workers or a wrong variable name. Before, the import
  stopped there after it had already made the documents before it (#997).
