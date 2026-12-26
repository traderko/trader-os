CREATE TABLE IF NOT EXISTS brokers (
	id INTEGER NOT NULL, 
	name VARCHAR, 
	server VARCHAR, 
	PRIMARY KEY (id), 
	UNIQUE (name), 
	UNIQUE (server)
);

CREATE TABLE IF NOT EXISTS economic_events (
	id INTEGER NOT NULL, 
	event_name VARCHAR NOT NULL, 
	currency VARCHAR NOT NULL, 
	impact INTEGER NOT NULL, 
	event_time DATETIME NOT NULL, 
	broker_date DATE NOT NULL, 
	created_at DATETIME DEFAULT CURRENT_TIMESTAMP NOT NULL, 
	PRIMARY KEY (id), 
	CONSTRAINT uq_economic_event_name_time UNIQUE (event_name, event_time)
);

CREATE INDEX IF NOT EXISTS ix_economic_events_broker_date ON economic_events (broker_date);

CREATE TABLE IF NOT EXISTS signal_edge_sheets (
	id INTEGER NOT NULL, 
	asset_id VARCHAR(6) NOT NULL, 
	hour_at DATETIME NOT NULL, 
	price FLOAT NOT NULL, 
	day_open FLOAT NOT NULL, 
	day_high FLOAT NOT NULL, 
	day_low FLOAT NOT NULL, 
	signals JSON NOT NULL, 
	basis JSON NOT NULL, 
	memo TEXT NOT NULL, 
	bull INTEGER NOT NULL, 
	bear INTEGER NOT NULL, 
	saved_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id), 
	CONSTRAINT uq_asset_hour UNIQUE (asset_id, hour_at)
);

CREATE TABLE IF NOT EXISTS trade_lock_phrases (
	id INTEGER NOT NULL, 
	phrase VARCHAR NOT NULL, 
	is_active BOOLEAN DEFAULT 0 NOT NULL, 
	phrase_type VARCHAR DEFAULT 'checkin' NOT NULL, 
	weight INTEGER, 
	created_at DATETIME DEFAULT CURRENT_TIMESTAMP NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (phrase)
);

CREATE TABLE IF NOT EXISTS trade_tags (
	id INTEGER NOT NULL, 
	name VARCHAR, 
	type VARCHAR(5) NOT NULL, 
	created_at DATETIME, 
	PRIMARY KEY (id), 
	CONSTRAINT uq_trade_tags_name_type UNIQUE (name, type)
);

CREATE TABLE IF NOT EXISTS accounts (
	id INTEGER NOT NULL, 
	account_number VARCHAR, 
	password_encrypted VARCHAR, 
	broker_id INTEGER, 
	is_default BOOLEAN DEFAULT 0 NOT NULL, 
	lock_enabled BOOLEAN DEFAULT 1 NOT NULL, 
	archived BOOLEAN DEFAULT 0 NOT NULL, 
	label VARCHAR, 
	PRIMARY KEY (id), 
	FOREIGN KEY(broker_id) REFERENCES brokers (id)
);

CREATE UNIQUE INDEX IF NOT EXISTS ix_accounts_account_number ON accounts (account_number);

CREATE INDEX IF NOT EXISTS ix_accounts_id ON accounts (id);

CREATE TABLE IF NOT EXISTS account_events (
	id INTEGER NOT NULL, 
	ticket INTEGER, 
	time DATETIME, 
	event_type VARCHAR, 
	amount FLOAT, 
	balance FLOAT, 
	comment VARCHAR, 
	account_id INTEGER, 
	PRIMARY KEY (id), 
	FOREIGN KEY(account_id) REFERENCES accounts (id)
);

CREATE INDEX IF NOT EXISTS ix_account_events_id ON account_events (id);

CREATE UNIQUE INDEX IF NOT EXISTS ix_account_events_ticket ON account_events (ticket);

CREATE INDEX IF NOT EXISTS ix_account_events_time ON account_events (time);

CREATE TABLE IF NOT EXISTS trade_locks (
	id INTEGER NOT NULL, 
	account_id INTEGER NOT NULL, 
	unlocked_until DATETIME, 
	active_reason VARCHAR, 
	consec_loss_active BOOLEAN DEFAULT 0 NOT NULL, 
	consec_loss_since DATETIME, 
	manual_lock_since DATETIME, 
	manual_lock_until DATETIME, 
	updated_at DATETIME DEFAULT CURRENT_TIMESTAMP, 
	PRIMARY KEY (id), 
	UNIQUE (account_id), 
	FOREIGN KEY(account_id) REFERENCES accounts (id)
);

CREATE TABLE IF NOT EXISTS trades (
	id INTEGER NOT NULL, 
	ticket INTEGER, 
	symbol VARCHAR, 
	position VARCHAR, 
	volume FLOAT, 
	price_open FLOAT, 
	price_close FLOAT, 
	profit FLOAT, 
	open_time DATETIME, 
	close_time DATETIME, 
	commission FLOAT, 
	magic INTEGER, 
	group_id INTEGER, 
	sl FLOAT, 
	tp FLOAT, 
	close_reason VARCHAR, 
	loss_aversion VARCHAR, 
	balance_before FLOAT, 
	account_id INTEGER, 
	PRIMARY KEY (id), 
	FOREIGN KEY(account_id) REFERENCES accounts (id)
);

CREATE INDEX IF NOT EXISTS ix_trades_group_id ON trades (group_id);

CREATE INDEX IF NOT EXISTS ix_trades_id ON trades (id);

CREATE INDEX IF NOT EXISTS ix_trades_open_time ON trades (open_time);

CREATE INDEX IF NOT EXISTS ix_trades_symbol ON trades (symbol);

CREATE UNIQUE INDEX IF NOT EXISTS ix_trades_ticket ON trades (ticket);

CREATE TABLE IF NOT EXISTS trade_images (
	id INTEGER NOT NULL, 
	trade_id INTEGER, 
	file_path VARCHAR, 
	created_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(trade_id) REFERENCES trades (id)
);

CREATE TABLE IF NOT EXISTS trade_notes (
	id INTEGER NOT NULL, 
	trade_id INTEGER, 
	time_frame INTEGER, 
	entry_reason TEXT, 
	exit_reason TEXT, 
	loss_reason TEXT, 
	memo TEXT, 
	created_at DATETIME, 
	updated_at DATETIME, 
	PRIMARY KEY (id), 
	UNIQUE (trade_id), 
	FOREIGN KEY(trade_id) REFERENCES trades (id)
);

CREATE TABLE IF NOT EXISTS trade_tag_map (
	id INTEGER NOT NULL, 
	trade_id INTEGER, 
	tag_id INTEGER, 
	auto INTEGER, 
	PRIMARY KEY (id), 
	FOREIGN KEY(trade_id) REFERENCES trades (id), 
	FOREIGN KEY(tag_id) REFERENCES trade_tags (id)
);
