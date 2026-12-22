-- flito removes backgrounds too, so the matting service and its budget line are gone, and depth and part
-- masks with them.
DELETE FROM gpu_engine_config WHERE service = 'matting';

-- Whatever matting was allowed to push off a card, flito may now: the work moved, not the need.
UPDATE gpu_engine_config
SET evictable_by = (
    SELECT COALESCE(jsonb_agg(DISTINCT CASE WHEN t.name = 'matting' THEN 'flito' ELSE t.name END), '[]'::jsonb)
    FROM jsonb_array_elements_text(evictable_by) AS t(name)
    WHERE NOT (t.name = 'matting' AND service = 'flito')
)
WHERE evictable_by @> '["matting"]'::jsonb;

DELETE FROM settings WHERE key IN ('matting_service_url', 'depth_service_url');
