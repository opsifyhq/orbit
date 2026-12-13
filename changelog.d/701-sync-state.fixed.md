- The queue no longer shows a source issue as "pending" after its comment and its
  labels were both written. When the two updates of one run ended in the same moment,
  the state shown on the queue item was derived before the other update was visible
  and stayed `pending` although both were synchronized (#701).
