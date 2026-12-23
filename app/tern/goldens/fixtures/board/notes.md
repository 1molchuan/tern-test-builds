# Platform

## Todo

- [ ] Migrate the sync service to the new queue, keeping the old consumers running until every region has moved over #infra 📅 2099-06-12
  Why: the old queue drops messages under load, and its vendor ends support in the spring.
  Plan, one region at a time:
  1. Mirror writes to both queues behind the `dual_write` flag.
  2. Compare the consumers' outputs for a week; the dashboard flags any mismatch.
  3. Switch reads over, then stop the mirror.
  4. Delete the old consumers once nothing has read from them for 30 days.

  Risks: the EU region still pins the old client library, so it moves last. Billing reads the
  queue directly and needs its own cutover; Dana owns that part.

  Rollback: turn `dual_write` back on and point reads at the old queue. Nothing is deleted
  before step 4, so every step is reversible until then.
  - [x] Mirror writes
  - [ ] Compare outputs
  - [ ] Switch reads
- [ ] Rotate the staging certificates #security

## Done

- [x] Pick the new queue #infra
