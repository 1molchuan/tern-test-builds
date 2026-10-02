-- A small record shop: artists, albums, tracks, customers and their
-- invoices. Foreign keys, a view, indices and a trigger; NULLs, cover images
-- (tiny PNGs), long liner notes, JSON metadata and ISO dates.

CREATE TABLE genres (
	id   INTEGER PRIMARY KEY,
	name TEXT NOT NULL UNIQUE
);

CREATE TABLE artists (
	id      INTEGER PRIMARY KEY AUTOINCREMENT,
	name    TEXT NOT NULL,
	country TEXT,
	formed  INTEGER CHECK (formed IS NULL OR formed > 1900)
);

CREATE TABLE albums (
	id        INTEGER PRIMARY KEY AUTOINCREMENT,
	artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
	title     TEXT NOT NULL,
	released  TEXT,
	cover     BLOB,
	notes     TEXT,
	meta      TEXT DEFAULT '{}'
);

CREATE TABLE tracks (
	id           INTEGER PRIMARY KEY AUTOINCREMENT,
	album_id     INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
	genre_id     INTEGER REFERENCES genres(id) ON DELETE SET NULL,
	number       INTEGER NOT NULL,
	name         TEXT NOT NULL,
	milliseconds INTEGER NOT NULL,
	price        REAL NOT NULL DEFAULT 0.99,
	UNIQUE (album_id, number)
);

CREATE TABLE customers (
	id         INTEGER PRIMARY KEY,
	first_name TEXT NOT NULL,
	last_name  TEXT NOT NULL,
	email      TEXT UNIQUE COLLATE NOCASE,
	city       TEXT,
	joined     TEXT NOT NULL DEFAULT (date('now'))
);

CREATE TABLE invoices (
	id          INTEGER PRIMARY KEY,
	customer_id INTEGER NOT NULL REFERENCES customers(id),
	issued      TEXT NOT NULL,
	total       NUMERIC NOT NULL DEFAULT 0
);

CREATE TABLE invoice_items (
	invoice_id INTEGER NOT NULL REFERENCES invoices(id) ON DELETE CASCADE,
	track_id   INTEGER NOT NULL REFERENCES tracks(id),
	unit_price REAL NOT NULL,
	quantity   INTEGER NOT NULL DEFAULT 1,
	PRIMARY KEY (invoice_id, track_id)
) WITHOUT ROWID;

CREATE INDEX tracks_album ON tracks (album_id, number);
CREATE INDEX tracks_genre ON tracks (genre_id) WHERE genre_id IS NOT NULL;
CREATE INDEX invoices_customer ON invoices (customer_id, issued DESC);

CREATE VIEW album_lengths AS
	SELECT ar.name AS artist, al.title AS album, count(t.id) AS tracks,
		round(sum(t.milliseconds) / 60000.0, 1) AS minutes
	FROM albums al
	JOIN artists ar ON ar.id = al.artist_id
	LEFT JOIN tracks t ON t.album_id = al.id
	GROUP BY al.id;

CREATE TRIGGER invoice_total AFTER INSERT ON invoice_items
BEGIN
	UPDATE invoices SET total = total + NEW.unit_price * NEW.quantity
	WHERE id = NEW.invoice_id;
END;

INSERT INTO genres (id, name) VALUES
	(1, 'Rock'),
	(2, 'Jazz'),
	(3, 'Electronic'),
	(4, 'Classical'),
	(5, 'Hip Hop'),
	(6, 'Folk'),
	(7, 'Ambient'),
	(8, 'Soul');

INSERT INTO artists (name, country, formed) VALUES
	('Glass Harbor', 'Norway', 2011),
	('The Paper Lanterns', 'United Kingdom', 1998),
	('Mira Okafor', 'Nigeria', NULL),
	('Velvet Static', 'United States', 2004),
	('Kōji Arata', 'Japan', 1987),
	('Los Ríos Quietos', 'Mexico', 2015),
	('Ana Lindqvist Trio', 'Sweden', 2009),
	('Northern Signal', NULL, 2019),
	('Café Rémy', 'France', 1972),
	('Deep Cartography', 'Canada', 2013),
	('Hollow Orchard', 'Ireland', 2001),
	('Sable & Ash', 'Australia', 2017);

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (1, 'Cartography', '1979-05-02', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63F8BA4C198E1888E30000E2321BE1E290C6B10000000049454E44AE426082', NULL, '{"label": "Driftwood", "formats": ["vinyl", "cd"], "catalog": "DW-1001", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (1, 'Ember Hollow Static', '1978-05-13', NULL, 'Recorded over 8 days in a converted lighthouse. Recorded over 8 days in a converted lighthouse. Recorded over 8 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Driftwood", "formats": ["cd", "vinyl"], "catalog": "DW-1002", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (2, 'Meridian', '1986-02-08', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63B8E31605470CC4710071F217C1E2CA6DDD0000000049454E44AE426082', 'Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. Recorded over 17 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["vinyl", "cassette"], "catalog": "DW-1003", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (2, 'Echo', NULL, X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63981675078E1888E30000E7721CC1A188B6240000000049454E44AE426082', 'Recorded over 21 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Driftwood", "formats": ["flac", "cassette"], "catalog": "DW-1004", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (2, 'Harbor Lantern Meridian', '1991-11-09', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000000E49444154789C63D040020CC47100C334078105F1B4870000000049454E44AE426082', NULL, '{"label": "Small Hours", "formats": ["vinyl", "flac"], "catalog": "DW-1005", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (3, 'Ember Drift Static', '2019-07-15', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63706AFF0A470CC47100C9E21BE1A60833130000000049454E44AE426082', 'Recorded over 37 days in a converted lighthouse. Recorded over 37 days in a converted lighthouse. Recorded over 37 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["cassette", "cd"], "catalog": "DW-1006", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (4, 'Harbor', '1996-11-24', NULL, 'Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["flac", "cassette"], "catalog": "DW-1007", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (4, 'River Drift', '1981-07-26', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C6308385101470CC4710087D2190100C878B40000000049454E44AE426082', 'Recorded over 10 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["cd", "cassette"], "catalog": "DW-1008", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (5, 'Ledger', '1981-12-18', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63B8E31605470CC4710071F217C1E2CA6DDD0000000049454E44AE426082', NULL, '{"label": "Small Hours", "formats": ["flac", "cassette"], "catalog": "DW-1009", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (5, 'Drift Morning', '2015-12-05', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63981675078E1888E30000E7721CC1A188B6240000000049454E44AE426082', 'Recorded over 7 days in a converted church. Recorded over 7 days in a converted church. Recorded over 7 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["vinyl", "cassette"], "catalog": "DW-1010", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (5, 'Salt River Bloom', '2014-12-24', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000000E49444154789C63D040020CC47100C334078105F1B4870000000049454E44AE426082', 'Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. Recorded over 21 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["vinyl", "cd"], "catalog": "DW-1011", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (6, 'Drift', '1985-07-03', NULL, 'Recorded over 34 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["cd", "flac"], "catalog": "DW-1012", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (6, 'Cartography', NULL, X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63F8BA4C198E1888E30000E2321BE1E290C6B10000000049454E44AE426082', NULL, '{"label": "Self-released", "formats": ["vinyl", "cassette"], "catalog": "DW-1013", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (7, 'Echo Quiet', '1987-04-14', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C6308385101470CC4710087D2190100C878B40000000049454E44AE426082', 'Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. Recorded over 30 days in a converted warehouse. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["flac", "cassette"], "catalog": "DW-1014", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (7, 'Velvet Orchard', '1982-06-12', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63B8E31605470CC4710071F217C1E2CA6DDD0000000049454E44AE426082', 'Recorded over 14 days in a converted barn. 
Second pressing adds a hidden track.', '{"label": "Northline", "formats": ["vinyl", "cd"], "catalog": "DW-1015", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (7, 'Harbor Quiet River', '1975-05-15', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63981675078E1888E30000E7721CC1A188B6240000000049454E44AE426082', 'Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. Recorded over 12 days in a converted lighthouse. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["flac", "vinyl"], "catalog": "DW-1016", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (8, 'Lumen Ledger', '2010-03-15', NULL, NULL, '{"label": "Self-released", "formats": ["cassette", "cd"], "catalog": "DW-1017", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (9, 'Bloom Cartography', '1980-08-01', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63706AFF0A470CC47100C9E21BE1A60833130000000049454E44AE426082', 'Recorded over 15 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["cd", "vinyl"], "catalog": "DW-1018", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (10, 'Ember Lantern Tide', '1988-07-27', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63F8BA4C198E1888E30000E2321BE1E290C6B10000000049454E44AE426082', 'Recorded over 37 days in a converted church. Recorded over 37 days in a converted church. Recorded over 37 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Driftwood", "formats": ["vinyl", "cassette"], "catalog": "DW-1019", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (10, 'Cartography Orchard Bloom', '1997-08-18', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C6308385101470CC4710087D2190100C878B40000000049454E44AE426082', 'Recorded over 25 days in a converted warehouse. Recorded over 25 days in a converted warehouse. Recorded over 25 days in a converted warehouse. 
Second pressing adds a hidden track.', '{"label": "Driftwood", "formats": ["vinyl", "cd"], "catalog": "DW-1020", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (11, 'Morning River', '1982-09-15', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63B8E31605470CC4710071F217C1E2CA6DDD0000000049454E44AE426082', NULL, '{"label": "Northline", "formats": ["vinyl", "flac"], "catalog": "DW-1021", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (11, 'Cinder Quiet', NULL, NULL, 'Recorded over 13 days in a converted church. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["cd", "flac"], "catalog": "DW-1022", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (11, 'Tide Lumen Hollow', '2001-09-28', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000000E49444154789C63D040020CC47100C334078105F1B4870000000049454E44AE426082', 'Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. Recorded over 8 days in a converted warehouse. 
Second pressing adds a hidden track.', '{"label": "Small Hours", "formats": ["cd", "cassette"], "catalog": "DW-1023", "remastered": false}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (12, 'Echo Lumen Hollow', '2004-07-29', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001049444154789C63706AFF0A470CC47100C9E21BE1A60833130000000049454E44AE426082', 'Recorded over 17 days in a converted barn. 
Second pressing adds a hidden track.', '{"label": "Self-released", "formats": ["cd", "vinyl"], "catalog": "DW-1024", "remastered": true}');

INSERT INTO albums (artist_id, title, released, cover, notes, meta) VALUES (12, 'Morning North Cinder', '1977-08-07', X'89504E470D0A1A0A0000000D4948445200000004000000040802000000269309290000001149444154789C63F8BA4C198E1888E30000E2321BE1E290C6B10000000049454E44AE426082', NULL, '{"label": "Driftwood", "formats": ["flac", "cd"], "catalog": "DW-1025", "remastered": false}');


INSERT INTO tracks (album_id, genre_id, number, name, milliseconds, price) VALUES
	(1, 6, 1, 'Salt Drift', 329476, 1.29),
	(1, 2, 2, 'Signal Velvet', 213932, 1.99),
	(1, NULL, 3, 'Paper Static', 348049, 0.99),
	(1, 2, 4, 'Bloom North Signal', 298704, 0.99),
	(1, 6, 5, 'Harbor Ash Bloom', 140481, 1.99),
	(1, 3, 6, 'Cartography Cinder Signal', 184130, 0.99),
	(2, 3, 1, 'Meridian Glass', 415640, 1.99),
	(2, 3, 2, 'Orchard Echo', 106218, 0.99),
	(2, 3, 3, 'Hollow', 322441, 0.99),
	(2, 4, 4, 'Tide Quiet', 248598, 0.99),
	(3, 7, 1, 'Quiet Echo', 532358, 0.99),
	(3, 6, 2, 'Cinder', 335208, 1.99),
	(3, 1, 3, 'Echo Orchard', 325752, 0.99),
	(3, NULL, 4, 'Lumen', 513995, 0.99),
	(3, 2, 5, 'Orchard Morning', 386753, 0.99),
	(3, 8, 6, 'Ledger Hollow', 506184, 0.99),
	(3, 4, 7, 'Velvet', 240184, 0.99),
	(3, 8, 8, 'Hollow', 389507, 0.99),
	(3, 6, 9, 'Glass', 416141, 0.99),
	(3, 8, 10, 'Glass Hollow', 361208, 0.99),
	(4, 8, 1, 'Echo Static', 166897, 1.99),
	(4, 8, 2, 'Cartography', 260664, 0.99),
	(4, 4, 3, 'Ash Signal', 445996, 1.29),
	(4, 3, 4, 'Lumen', 470453, 1.29),
	(4, NULL, 5, 'Quiet Orchard', 340228, 0.99),
	(4, 8, 6, 'Cartography', 180351, 0.99),
	(4, 7, 7, 'Salt Ash', 272794, 1.99),
	(4, 2, 8, 'North Paper', 473615, 1.29),
	(4, 8, 9, 'Paper', 325926, 0.99),
	(5, 5, 1, 'Hollow Drift', 363572, 0.99),
	(5, 2, 2, 'Velvet', 139072, 1.29),
	(5, 3, 3, 'Ember Lumen', 236791, 0.99),
	(5, 3, 4, 'Ledger Quiet Cartography', 376332, 1.99),
	(5, 1, 5, 'Signal Quiet', 514214, 0.99),
	(5, 2, 6, 'Signal Quiet Tide', 515284, 1.29),
	(5, NULL, 7, 'Drift', 211605, 0.99),
	(6, 1, 1, 'Glass', 272813, 1.99),
	(6, 1, 2, 'Drift Orchard', 371255, 0.99),
	(6, 5, 3, 'Harbor', 121413, 0.99),
	(6, 5, 4, 'River Bloom', 373441, 0.99),
	(6, 3, 5, 'Glass Hollow', 236831, 1.29),
	(6, 1, 6, 'Quiet', 103045, 0.99),
	(7, 4, 1, 'Hollow Morning', 329385, 0.99),
	(7, 7, 2, 'Ledger Morning Echo', 360649, 1.29),
	(7, 4, 3, 'Velvet Paper', 531357, 0.99),
	(7, 1, 4, 'North Ember Orchard', 132079, 1.29),
	(7, NULL, 5, 'Harbor Ember Signal', 443770, 1.99),
	(7, 5, 6, 'Drift Velvet', 118717, 1.99),
	(7, 8, 7, 'Harbor Quiet', 96899, 1.29),
	(7, 6, 8, 'Paper Echo', 223160, 0.99),
	(7, 3, 9, 'Static North', 95560, 1.29),
	(8, 5, 1, 'Morning', 358593, 0.99),
	(8, 1, 2, 'Hollow Lumen', 142632, 1.29),
	(8, 7, 3, 'Orchard', 402652, 0.99),
	(8, 4, 4, 'Tide River Bloom', 139293, 0.99),
	(8, 8, 5, 'Lumen Paper Cinder', 173361, 1.29),
	(8, 7, 6, 'Ember Salt', 479749, 0.99),
	(8, NULL, 7, 'Ledger', 401216, 0.99),
	(9, 3, 1, 'Ember', 429034, 1.29),
	(9, 8, 2, 'Cartography', 387829, 0.99),
	(9, 4, 3, 'Bloom', 351531, 1.29),
	(9, 2, 4, 'Glass', 487306, 0.99),
	(10, 8, 1, 'Cinder', 227222, 0.99),
	(10, 4, 2, 'Velvet Cinder', 215972, 1.99),
	(10, 5, 3, 'Cartography Signal Morning', 497113, 0.99),
	(10, 3, 4, 'Signal Drift', 268944, 1.29),
	(10, 3, 5, 'Drift Meridian', 101537, 1.99),
	(10, 5, 6, 'Morning', 447322, 0.99),
	(10, NULL, 7, 'Ledger Morning', 247492, 1.29),
	(10, 4, 8, 'Glass Lumen Lantern', 258407, 0.99),
	(10, 2, 9, 'Tide River Glass', 524862, 1.99),
	(11, 2, 1, 'Static Signal Meridian', 169312, 1.29),
	(11, 5, 2, 'Orchard Drift', 154075, 1.29),
	(11, 1, 3, 'Morning Cartography', 178396, 0.99),
	(11, 5, 4, 'Ledger Glass Cartography', 476253, 0.99),
	(11, 2, 5, 'North Cartography Paper', 535523, 1.29),
	(11, 6, 6, 'Paper', 534935, 1.99),
	(12, 5, 1, 'Salt Tide', 227756, 1.29),
	(12, 7, 2, 'Cartography', 403898, 0.99),
	(12, NULL, 3, 'Ash Lumen', 239260, 0.99),
	(12, 5, 4, 'Lantern Ember', 427903, 0.99),
	(13, 6, 1, 'Ash Hollow', 194535, 1.29),
	(13, 7, 2, 'Tide Lumen Bloom', 385535, 0.99),
	(13, 7, 3, 'Ember', 331380, 0.99),
	(13, 3, 4, 'Morning Ember', 184528, 1.99),
	(13, 5, 5, 'Paper River Quiet', 307970, 0.99),
	(14, 2, 1, 'Echo Ledger Cartography', 182730, 0.99),
	(14, 8, 2, 'Static', 383561, 0.99),
	(14, 7, 3, 'Paper Lumen Glass', 168188, 0.99),
	(14, 6, 4, 'Signal Harbor', 386438, 0.99),
	(14, NULL, 5, 'Velvet North', 230453, 0.99),
	(14, 7, 6, 'Cinder', 295717, 1.99),
	(15, 6, 1, 'Cartography Quiet', 489322, 0.99),
	(15, 3, 2, 'Quiet Meridian North', 455056, 0.99),
	(15, 4, 3, 'Quiet', 296620, 1.99),
	(15, 3, 4, 'Ash River Tide', 111904, 1.99),
	(15, 2, 5, 'Meridian Morning Tide', 300269, 1.99),
	(15, 3, 6, 'Velvet Lantern Orchard', 368870, 0.99),
	(15, 1, 7, 'Signal Echo Lumen', 95716, 0.99),
	(15, 5, 8, 'Meridian Ember', 162091, 1.29),
	(15, 2, 9, 'Salt Lumen Lantern', 131884, 1.29),
	(16, NULL, 1, 'Cartography Quiet', 212221, 0.99),
	(16, 5, 2, 'Echo', 336534, 1.29),
	(16, 8, 3, 'Bloom Velvet', 370921, 0.99),
	(16, 5, 4, 'Tide Ash', 123997, 0.99),
	(16, 7, 5, 'Morning Ledger', 137515, 1.29),
	(16, 6, 6, 'Ledger Ash', 213901, 1.99),
	(16, 6, 7, 'Salt', 471612, 1.99),
	(16, 4, 8, 'Ledger Cartography', 98540, 1.29),
	(17, 8, 1, 'Static', 200074, 1.29),
	(17, 4, 2, 'Velvet Glass', 233947, 1.29),
	(17, 8, 3, 'Drift', 414867, 0.99),
	(17, NULL, 4, 'Morning Ash', 443805, 0.99),
	(17, 4, 5, 'Cartography Ember', 107388, 0.99),
	(17, 7, 6, 'Ember Salt Harbor', 330741, 1.29),
	(17, 3, 7, 'Signal', 267618, 0.99),
	(17, 8, 8, 'Bloom Hollow', 111721, 1.29),
	(17, 3, 9, 'North Paper Glass', 152125, 0.99),
	(18, 7, 1, 'Signal North', 159858, 0.99),
	(18, 7, 2, 'North Lumen River', 141011, 0.99),
	(18, 8, 3, 'Static North Echo', 196201, 1.29),
	(18, 1, 4, 'Cinder Morning', 426172, 1.99),
	(19, 2, 1, 'Ember Cartography Glass', 516180, 0.99),
	(19, NULL, 2, 'Static Cinder', 127952, 1.29),
	(19, 1, 3, 'Quiet Paper', 232453, 1.29),
	(19, 2, 4, 'River Tide', 107717, 0.99),
	(19, 8, 5, 'Morning', 502034, 1.99),
	(20, 3, 1, 'Ash Morning', 355330, 0.99),
	(20, 5, 2, 'Cinder', 526360, 0.99),
	(20, 6, 3, 'Paper Glass', 505954, 0.99),
	(20, 3, 4, 'Cartography Lumen', 224660, 1.99),
	(20, 1, 5, 'Bloom', 347544, 1.29),
	(20, 2, 6, 'Ash Lantern', 233879, 0.99),
	(20, 8, 7, 'Lantern Ash', 467124, 1.99),
	(20, NULL, 8, 'Velvet Orchard', 313544, 1.99),
	(20, 2, 9, 'Cinder Echo', 503813, 1.29),
	(20, 5, 10, 'Quiet Meridian', 290544, 1.29),
	(21, 4, 1, 'Static Glass', 192379, 0.99),
	(21, 4, 2, 'Orchard River', 266095, 0.99),
	(21, 4, 3, 'Quiet Velvet Hollow', 435598, 0.99),
	(21, 8, 4, 'Ember Lantern Tide', 524445, 0.99),
	(21, 4, 5, 'North Ember River', 157503, 0.99),
	(21, 4, 6, 'Drift Meridian', 134382, 1.29),
	(21, 5, 7, 'Glass Drift', 501322, 0.99),
	(21, 6, 8, 'Bloom', 209108, 0.99),
	(21, NULL, 9, 'Paper Orchard', 118155, 0.99),
	(22, 4, 1, 'Drift', 522160, 0.99),
	(22, 6, 2, 'Ash Ledger', 192069, 1.29),
	(22, 1, 3, 'Static', 511956, 1.99),
	(22, 7, 4, 'Signal Ash Lantern', 443141, 0.99),
	(22, 3, 5, 'Bloom', 303547, 1.29),
	(22, 1, 6, 'River Ledger Ash', 258767, 1.29),
	(23, 4, 1, 'Tide Lumen North', 299855, 1.99),
	(23, 3, 2, 'Tide Ash', 317169, 0.99),
	(23, 6, 3, 'Cartography', 336647, 0.99),
	(23, 3, 4, 'Tide Ember', 430893, 1.99),
	(23, NULL, 5, 'Meridian', 421209, 1.29),
	(23, 5, 6, 'Orchard North', 179837, 0.99),
	(23, 7, 7, 'Lantern', 352168, 0.99),
	(24, 6, 1, 'Ember Morning', 122983, 1.99),
	(24, 3, 2, 'Salt', 430714, 0.99),
	(24, 3, 3, 'Drift Static Morning', 391446, 0.99),
	(24, 3, 4, 'Cartography', 296104, 1.29),
	(24, 4, 5, 'Orchard', 475047, 0.99),
	(24, 1, 6, 'Echo', 445170, 1.29),
	(25, 5, 1, 'Drift Glass Echo', 435277, 1.99),
	(25, 7, 2, 'Meridian Velvet', 299059, 1.29),
	(25, NULL, 3, 'Hollow Glass Harbor', 107255, 0.99),
	(25, 8, 4, 'Glass Velvet Lumen', 533590, 0.99);

INSERT INTO customers (id, first_name, last_name, email, city, joined) VALUES
	(1, 'Zeb', 'Petrov', 'zeb.petrov1@example.com', 'Austin', '2019-08-08'),
	(2, 'Cyrus', 'Eriksen', 'cyrus.eriksen2@example.com', 'Leeds', '2021-05-31'),
	(3, 'Lena', 'Castillo', 'lena.castillo3@example.com', NULL, '2021-10-29'),
	(4, 'Quinn', 'Brooks', 'quinn.brooks4@example.com', 'Oslo', '2022-07-27'),
	(5, 'Eli', 'Castillo', NULL, 'Leeds', '2023-05-12'),
	(6, 'Xan', 'Quinlan', 'xan.quinlan6@example.com', 'Lagos', '2019-04-22'),
	(7, 'Yara', 'Quinlan', 'yara.quinlan7@example.com', 'Austin', '2022-08-29'),
	(8, 'Zeb', 'Eriksen', 'zeb.eriksen8@example.com', 'Oslo', '2023-10-22'),
	(9, 'Cyrus', 'Tanaka', 'cyrus.tanaka9@example.com', 'Lagos', '2020-02-01'),
	(10, 'Eli', 'Petrov', 'eli.petrov10@example.com', 'Toronto', '2023-07-19'),
	(11, 'Zeb', 'Fontaine', 'zeb.fontaine11@example.com', 'Osaka', '2019-05-15'),
	(12, 'Lena', 'Tanaka', 'lena.tanaka12@example.com', 'Toronto', '2019-11-22'),
	(13, 'Kai', 'Tanaka', 'kai.tanaka13@example.com', 'Toronto', '2023-07-29'),
	(14, 'Oto', 'Eriksen', 'oto.eriksen14@example.com', 'Toronto', '2021-10-25'),
	(15, 'Pia', 'Garcia', 'pia.garcia15@example.com', 'Lyon', '2020-06-22'),
	(16, 'Theo', 'Quinlan', 'theo.quinlan16@example.com', 'Osaka', '2020-10-15'),
	(17, 'Lena', 'Brooks', 'lena.brooks17@example.com', 'Osaka', '2020-01-08'),
	(18, 'Milo', 'Fontaine', NULL, 'Toronto', '2022-10-23'),
	(19, 'Kai', 'Moreau', 'kai.moreau19@example.com', 'Lisbon', '2023-06-11'),
	(20, 'Zeb', 'Ito', 'zeb.ito20@example.com', 'Lagos', '2023-04-23'),
	(21, 'Quinn', 'Brooks', 'quinn.brooks21@example.com', 'Leeds', '2023-11-23'),
	(22, 'Oto', 'Rossi', 'oto.rossi22@example.com', 'Mexico City', '2022-04-02'),
	(23, 'Wren', 'Dube', 'wren.dube23@example.com', 'Toronto', '2022-01-02'),
	(24, 'Uma', 'Moreau', 'uma.moreau24@example.com', 'Leeds', '2020-06-26'),
	(25, 'Milo', 'Larsen', 'milo.larsen25@example.com', 'Lyon', '2019-10-27'),
	(26, 'Lena', 'Kowalski', 'lena.kowalski26@example.com', 'Lagos', '2021-06-24'),
	(27, 'Hana', 'Fontaine', 'hana.fontaine27@example.com', 'Lyon', '2023-03-03'),
	(28, 'Bo', 'Jensen', 'bo.jensen28@example.com', 'Mexico City', '2020-06-03'),
	(29, 'Jun', 'Sato', 'jun.sato29@example.com', 'Leeds', '2023-02-10'),
	(30, 'Ada', 'Brooks', 'ada.brooks30@example.com', 'Osaka', '2019-11-02'),
	(31, 'Jun', 'Tanaka', NULL, 'Austin', '2021-05-05'),
	(32, 'Quinn', 'Larsen', 'quinn.larsen32@example.com', 'Oslo', '2019-09-28'),
	(33, 'Pia', 'Haddad', 'pia.haddad33@example.com', 'Lyon', '2022-08-30'),
	(34, 'Bo', 'Arendt', 'bo.arendt34@example.com', 'Oslo', '2019-01-06'),
	(35, 'Sana', 'Larsen', 'sana.larsen35@example.com', 'Toronto', '2019-08-06'),
	(36, 'Quinn', 'Larsen', 'quinn.larsen36@example.com', 'Mexico City', '2020-04-04'),
	(37, 'Nia', 'Sato', 'nia.sato37@example.com', 'Toronto', '2022-04-21'),
	(38, 'Eli', 'Garcia', 'eli.garcia38@example.com', 'Leeds', '2022-07-01'),
	(39, 'Pia', 'Fontaine', 'pia.fontaine39@example.com', 'Lisbon', '2019-01-29'),
	(40, 'Zeb', 'Haddad', 'zeb.haddad40@example.com', 'Lisbon', '2021-07-12');

INSERT INTO invoices (id, customer_id, issued) VALUES
	(1, 7, '2023-02-16 08:41:00'),
	(2, 39, '2024-04-15 02:44:00'),
	(3, 16, '2023-04-26 22:30:00'),
	(4, 10, '2023-10-28 20:48:00'),
	(5, 33, '2023-08-14 06:51:00'),
	(6, 31, '2024-06-04 22:29:00'),
	(7, 6, '2024-06-24 03:06:00'),
	(8, 18, '2024-04-08 00:33:00'),
	(9, 11, '2024-06-27 07:56:00'),
	(10, 2, '2023-11-15 08:52:00'),
	(11, 37, '2023-05-05 21:59:00'),
	(12, 23, '2023-04-14 06:51:00'),
	(13, 3, '2024-05-22 13:05:00'),
	(14, 13, '2024-01-24 18:28:00'),
	(15, 14, '2023-05-28 22:29:00'),
	(16, 19, '2023-12-14 10:11:00'),
	(17, 19, '2023-08-21 09:21:00'),
	(18, 21, '2024-03-14 08:51:00'),
	(19, 35, '2024-02-17 05:16:00'),
	(20, 34, '2023-05-28 02:49:00'),
	(21, 33, '2023-07-09 17:52:00'),
	(22, 8, '2024-04-08 12:11:00'),
	(23, 21, '2023-09-16 22:51:00'),
	(24, 28, '2024-04-15 07:16:00'),
	(25, 17, '2023-11-08 16:54:00'),
	(26, 23, '2024-02-28 11:51:00'),
	(27, 38, '2023-06-18 05:26:00'),
	(28, 18, '2023-08-08 13:13:00'),
	(29, 11, '2023-06-22 00:07:00'),
	(30, 20, '2024-06-17 23:13:00'),
	(31, 3, '2023-01-10 04:30:00'),
	(32, 28, '2024-05-25 13:41:00'),
	(33, 7, '2023-11-02 12:41:00'),
	(34, 30, '2023-01-15 07:32:00'),
	(35, 11, '2024-06-05 12:46:00'),
	(36, 31, '2024-01-08 23:11:00'),
	(37, 27, '2024-06-24 09:18:00'),
	(38, 4, '2023-01-10 16:34:00'),
	(39, 38, '2023-07-13 01:57:00'),
	(40, 34, '2023-06-09 09:47:00'),
	(41, 30, '2023-08-03 08:00:00'),
	(42, 17, '2023-11-07 06:42:00'),
	(43, 20, '2023-08-22 06:00:00'),
	(44, 9, '2024-01-22 09:44:00'),
	(45, 17, '2024-03-18 21:04:00'),
	(46, 12, '2023-11-26 02:34:00'),
	(47, 13, '2023-12-27 01:20:00'),
	(48, 36, '2023-03-28 05:35:00'),
	(49, 10, '2024-05-25 00:45:00'),
	(50, 30, '2023-10-01 00:51:00'),
	(51, 32, '2024-07-05 08:32:00'),
	(52, 22, '2023-03-10 18:54:00'),
	(53, 17, '2024-02-08 10:20:00'),
	(54, 32, '2023-10-21 23:41:00'),
	(55, 13, '2023-08-19 21:37:00'),
	(56, 26, '2023-08-07 17:58:00'),
	(57, 31, '2024-03-19 05:33:00'),
	(58, 40, '2023-04-18 01:54:00'),
	(59, 12, '2023-03-15 19:25:00'),
	(60, 20, '2024-02-14 07:26:00');

INSERT INTO invoice_items (invoice_id, track_id, unit_price, quantity) VALUES
	(1, 70, 1.29, 1),
	(1, 103, 0.99, 1),
	(2, 155, 0.99, 1),
	(2, 133, 0.99, 1),
	(2, 127, 1.99, 1),
	(2, 64, 1.29, 1),
	(3, 27, 0.99, 1),
	(4, 133, 1.99, 2),
	(4, 156, 1.99, 1),
	(5, 77, 1.99, 1),
	(6, 97, 1.29, 2),
	(7, 45, 0.99, 1),
	(7, 58, 0.99, 1),
	(7, 27, 1.99, 1),
	(7, 67, 1.99, 1),
	(8, 134, 0.99, 1),
	(8, 68, 1.99, 1),
	(8, 76, 0.99, 1),
	(8, 165, 0.99, 1),
	(9, 50, 1.99, 1),
	(9, 100, 1.29, 2),
	(9, 85, 1.29, 1),
	(10, 147, 0.99, 2),
	(10, 79, 1.99, 1),
	(11, 9, 0.99, 1),
	(11, 7, 1.99, 1),
	(12, 8, 0.99, 1),
	(13, 12, 0.99, 1),
	(14, 99, 0.99, 1),
	(15, 9, 0.99, 1),
	(16, 34, 0.99, 1),
	(17, 109, 1.29, 1),
	(17, 67, 1.29, 1),
	(17, 6, 1.99, 1),
	(18, 74, 0.99, 2),
	(18, 159, 1.99, 1),
	(18, 8, 1.29, 2),
	(18, 106, 1.99, 1),
	(19, 24, 1.29, 1),
	(19, 148, 1.29, 1),
	(20, 14, 1.29, 1),
	(20, 2, 1.29, 1),
	(20, 90, 1.29, 1),
	(21, 73, 1.99, 1),
	(21, 55, 1.29, 1),
	(22, 126, 1.99, 1),
	(23, 103, 1.29, 1),
	(24, 96, 0.99, 1),
	(25, 98, 0.99, 2),
	(25, 162, 0.99, 1),
	(26, 134, 1.99, 1),
	(26, 40, 0.99, 2),
	(26, 116, 1.29, 1),
	(27, 86, 1.99, 1),
	(27, 119, 1.99, 1),
	(28, 40, 1.99, 1),
	(28, 64, 1.99, 1),
	(29, 49, 0.99, 1),
	(29, 67, 0.99, 2),
	(29, 27, 0.99, 1),
	(30, 112, 0.99, 1),
	(30, 71, 1.29, 1),
	(30, 51, 1.29, 2),
	(31, 112, 1.29, 2),
	(31, 57, 0.99, 1),
	(31, 129, 1.29, 2),
	(31, 162, 0.99, 1),
	(32, 59, 0.99, 1),
	(32, 168, 1.99, 1),
	(32, 165, 1.29, 2),
	(32, 150, 1.29, 1),
	(33, 103, 0.99, 1),
	(33, 162, 1.29, 2),
	(34, 133, 0.99, 2),
	(34, 47, 1.29, 1),
	(34, 168, 0.99, 1),
	(34, 84, 1.99, 1),
	(35, 133, 0.99, 2),
	(35, 90, 1.99, 1),
	(36, 164, 1.29, 1),
	(37, 54, 0.99, 1),
	(37, 48, 1.99, 1),
	(37, 101, 1.29, 1),
	(37, 132, 1.29, 2),
	(38, 108, 1.29, 1),
	(39, 58, 1.29, 2),
	(40, 119, 0.99, 1),
	(40, 55, 1.29, 1),
	(40, 43, 0.99, 1),
	(40, 34, 1.99, 2),
	(41, 121, 0.99, 1),
	(41, 91, 1.99, 2),
	(42, 124, 1.99, 1),
	(42, 1, 1.29, 1),
	(43, 125, 0.99, 1),
	(43, 110, 0.99, 1),
	(43, 160, 1.29, 1),
	(43, 164, 0.99, 1),
	(44, 163, 1.99, 1),
	(44, 150, 0.99, 1),
	(44, 4, 1.99, 1),
	(45, 149, 0.99, 1),
	(46, 40, 1.99, 1),
	(46, 54, 1.99, 1),
	(46, 104, 1.99, 1),
	(47, 136, 1.99, 2),
	(47, 21, 1.99, 1),
	(48, 108, 1.29, 2),
	(48, 60, 1.99, 1),
	(48, 36, 1.29, 2),
	(49, 64, 1.99, 1),
	(49, 128, 0.99, 1),
	(49, 43, 1.29, 2),
	(49, 139, 1.99, 1),
	(50, 108, 1.29, 1),
	(50, 20, 0.99, 1),
	(50, 47, 1.99, 1),
	(50, 164, 0.99, 2),
	(51, 9, 1.99, 2),
	(51, 55, 1.99, 1),
	(52, 88, 1.99, 1),
	(52, 122, 1.29, 2),
	(52, 135, 1.29, 2),
	(53, 75, 1.29, 1),
	(54, 129, 1.29, 1),
	(54, 70, 1.99, 2),
	(54, 130, 0.99, 1),
	(55, 33, 0.99, 1),
	(55, 151, 1.29, 2),
	(55, 163, 1.99, 1),
	(56, 2, 0.99, 1),
	(57, 129, 1.99, 2),
	(58, 55, 0.99, 2),
	(59, 10, 0.99, 1),
	(59, 108, 1.29, 1),
	(60, 78, 0.99, 1),
	(60, 48, 0.99, 2),
	(60, 108, 1.99, 1);
