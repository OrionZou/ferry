-- The ferry-ssh-worker session a terminal pane is attached to (Ferry), as JSON, so that the pane
-- attaches to it again when restored; NULL for a local terminal.
ALTER TABLE terminal_panes ADD COLUMN remote_session TEXT;
