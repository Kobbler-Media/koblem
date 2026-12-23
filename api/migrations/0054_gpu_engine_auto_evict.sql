-- Whether an engine is unloaded once it has sat idle with nothing in the queue wanting it. Off keeps it
-- loaded until a service in its evictable_by needs the card.
ALTER TABLE gpu_engine_config ADD COLUMN auto_evict BOOLEAN NOT NULL DEFAULT TRUE;

-- flito holds about 0.2 GiB while idle and hands it back in a quarter of a second.
UPDATE gpu_engine_config SET auto_evict = FALSE, updated_at = now() WHERE service = 'flito';
