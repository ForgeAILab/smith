# Unreleased

- Long conversations now summarize earlier work automatically at 200,000
  estimated tokens or 85% of the input budget, whichever comes first. Set
  `context.compaction.compact_above = 0` to restore the previous threshold.
  `/compact`, idle compaction, resume, model handoffs and CLI-managed chats
  keep their previous rules. No session migration is needed.
- `/context` and `/status` show the summary threshold. Headless runs report
  automatic summaries on stderr. The unused high watermark now gives a startup
  notice; the low watermark still controls trimming on overflow.
