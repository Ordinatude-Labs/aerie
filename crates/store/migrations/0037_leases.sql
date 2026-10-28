-- One row per singleton job, held by one process for a short time.
--
-- The scheduler is the reason this exists: two hubs on one store would both fire
-- every schedule. A holder renews its lease as it works, and a lease that expires
-- because its holder stopped is free for the next process to take.
CREATE TABLE leases (
    name       TEXT PRIMARY KEY,
    holder     TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
