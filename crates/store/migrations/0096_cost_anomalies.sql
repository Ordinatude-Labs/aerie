-- A day's spend that is out of line with the days before it, reported once.
--
-- Cost caps answer "may this call be paid for". They do not answer "is this installation spending
-- more than it usually does", and a cap set high enough not to interrupt work is also high enough
-- to hide a runaway loop until the month ends. This table is the record that a day was compared
-- with a baseline and what the comparison found.
--
-- `baseline_micros` is the mean of the days before the reported one, and `ratio_percent` is the
-- day's spend as a percentage of it. Both are stored rather than recomputed: a baseline moves as
-- days are added, and a report that recomputed itself would answer differently tomorrow about a
-- day that has not changed.
--
-- One row per provider per day, by primary key. A sweep runs every few minutes and must not report
-- the same day again: the insert either adds the first report or does nothing.
CREATE TABLE cost_anomaly_reports (
    provider_id    TEXT NOT NULL,
    day            TEXT NOT NULL,
    spent_micros   INTEGER NOT NULL,
    baseline_micros INTEGER NOT NULL,
    ratio_percent  INTEGER NOT NULL,
    reported_at    BIGINT NOT NULL,
    PRIMARY KEY (provider_id, day)
);

CREATE INDEX cost_anomaly_reports_day ON cost_anomaly_reports (day);
