-- The remote host whose tabs a group keeps together (Ferry), or NULL for a group of the user's.
ALTER TABLE tab_groups ADD COLUMN remote_host TEXT;
