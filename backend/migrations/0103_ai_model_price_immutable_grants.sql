-- The runtime role may read and append prices, but never edit or remove a price version.
REVOKE UPDATE, DELETE ON ai_model_prices FROM app_runtime;
GRANT SELECT, INSERT ON ai_model_prices TO app_runtime;
