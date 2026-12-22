-- flito takes over from SPAR3D as the image-to-rig engine.
--
-- The row is renamed rather than replaced, so an operator's card and eviction grants carry over.
-- flito is built for one card, so the candidate set shrinks to the home card. Measured peak is
-- 0.62 GiB including the CUDA context.
UPDATE gpu_engine_config
SET service = 'flito',
    peak_mb = 717,
    candidate_gpus = CASE WHEN home_gpu = '' THEN '[]'::jsonb ELSE jsonb_build_array(home_gpu) END,
    rules_json = 'Pinned to the Compose flito service GPU; change with the service deployment, never by spill.'
WHERE service = 'spar3d';

UPDATE gpu_engine_config
SET evictable_by = (
    SELECT jsonb_agg(CASE WHEN t.name = 'spar3d' THEN 'flito' ELSE t.name END)
    FROM jsonb_array_elements_text(evictable_by) AS t(name)
)
WHERE evictable_by @> '["spar3d"]'::jsonb;

-- The saved URL names a service that no longer exists; FLITO_SERVICE_URL or the settings page supply
-- the new one.
DELETE FROM settings WHERE key = 'spar3d_service_url';
