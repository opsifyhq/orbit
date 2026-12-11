-- People management (add, deactivate, reactivate, change role) moves from settings:write to
-- its own permission, members:write, so built-in Admins can manage people without changing
-- installation settings. Custom roles and API tokens that could manage people before keep
-- that ability: everything holding settings:write also gets members:write.
UPDATE custom_roles
SET permissions = array_append(permissions, 'members:write'), updated_at = now()
WHERE 'settings:write' = ANY(permissions) AND NOT ('members:write' = ANY(permissions));

UPDATE api_tokens
SET scopes = array_append(scopes, 'members:write')
WHERE 'settings:write' = ANY(scopes) AND NOT ('members:write' = ANY(scopes));
