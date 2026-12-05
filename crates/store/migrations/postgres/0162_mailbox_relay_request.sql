-- A relay a child queued for its supervisor to route.
--
-- §7.26's supervisor-mediated routing has two steps. The child writes a relay request to its
-- supervisor (the sender names a proposed target), and the supervisor chooses the target before a
-- copy reaches it. `relay_request` marks that waiting row, and `relay_target` records the target the
-- child proposed so the supervisor can see what was asked for without the body having to say it.
-- A forwarded copy has `relay_request = 0` and names the supervisor in `via`, the same provenance a
-- direct relay used before this step existed.
ALTER TABLE mailbox_messages ADD COLUMN relay_request INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mailbox_messages ADD COLUMN relay_target TEXT NOT NULL DEFAULT '';
