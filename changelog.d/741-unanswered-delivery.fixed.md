- A delivery that is given up because its last send never reported back no longer
  keeps the answer of an earlier send (#741). Its `response_status` is cleared, and
  the completion decision records it as uncertain, not as a refusal.
