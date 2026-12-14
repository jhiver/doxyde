-- Direct booking discount percentage (0..7) applied only to verified human visitors.
-- Bots, crawlers and unverified sessions receive the full price (0% discount).
ALTER TABLE booking_config ADD COLUMN direct_discount_pct INTEGER NOT NULL DEFAULT 0;
