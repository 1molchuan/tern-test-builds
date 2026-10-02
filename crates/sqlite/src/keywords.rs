//! SQL keywords and functions for completion and their documentation.
//!
//! The lists DB Browser for SQLite's editor completes and highlights
//! (`SqlUiLexer`): keywords (with the common type names) and SQLite's
//! built-in functions, each overload with its argument list and the
//! one-line description shown beside the completion. The JSON functions
//! join them here.

/// Keywords the SQL editor completes and highlights, uppercase, including
/// the type names `INT INTEGER REAL TEXT BLOB NUMERIC CHAR`.
pub const KEYWORDS: &[&str] = &[
	"ABORT",
	"ACTION",
	"ADD",
	"AFTER",
	"ALL",
	"ALTER",
	"ALWAYS",
	"ANALYZE",
	"AND",
	"ANY",
	"AS",
	"ASC",
	"ATTACH",
	"AUTOINCREMENT",
	"BEFORE",
	"BEGIN",
	"BETWEEN",
	"BY",
	"CASCADE",
	"CASE",
	"CAST",
	"CHECK",
	"COLLATE",
	"COLUMN",
	"COMMIT",
	"CONFLICT",
	"CONSTRAINT",
	"CREATE",
	"CROSS",
	"CURRENT",
	"CURRENT_DATE",
	"CURRENT_TIME",
	"CURRENT_TIMESTAMP",
	"DATABASE",
	"DEFAULT",
	"DEFERRABLE",
	"DEFERRED",
	"DELETE",
	"DESC",
	"DETACH",
	"DISTINCT",
	"DO",
	"DROP",
	"EACH",
	"ELSE",
	"END",
	"ESCAPE",
	"EXCEPT",
	"EXCLUSIVE",
	"EXISTS",
	"EXPLAIN",
	"FAIL",
	"FILTER",
	"FOLLOWING",
	"FOR",
	"FOREIGN",
	"FROM",
	"FULL",
	"GENERATED",
	"GLOB",
	"GROUP",
	"HAVING",
	"IF",
	"IGNORE",
	"IMMEDIATE",
	"IN",
	"INDEX",
	"INDEXED",
	"INITIALLY",
	"INNER",
	"INSERT",
	"INSTEAD",
	"INTERSECT",
	"INTO",
	"IS",
	"ISNULL",
	"JOIN",
	"KEY",
	"LEFT",
	"LIKE",
	"LIMIT",
	"MATCH",
	"NATURAL",
	"NO",
	"NOT",
	"NOTHING",
	"NOTNULL",
	"NULL",
	"OF",
	"OFFSET",
	"ON",
	"OR",
	"ORDER",
	"OUTER",
	"OVER",
	"PARTITION",
	"PLAN",
	"PRAGMA",
	"PRECEDING",
	"PRIMARY",
	"QUERY",
	"RAISE",
	"RANGE",
	"RECURSIVE",
	"REFERENCES",
	"REGEXP",
	"REINDEX",
	"RELEASE",
	"RENAME",
	"REPLACE",
	"RESTRICT",
	"RETURNING",
	"RIGHT",
	"ROLLBACK",
	"ROWID",
	"ROW",
	"ROWS",
	"SAVEPOINT",
	"SELECT",
	"SET",
	"STORED",
	"STRICT",
	"TABLE",
	"TEMP",
	"TEMPORARY",
	"THEN",
	"TO",
	"TRANSACTION",
	"TRIGGER",
	"UNBOUNDED",
	"UNION",
	"UNIQUE",
	"UPDATE",
	"USING",
	"VACUUM",
	"VALUES",
	"VIEW",
	"VIRTUAL",
	"WHEN",
	"WHERE",
	"WINDOW",
	"WITH",
	"WITHOUT",
	"INT",
	"INTEGER",
	"REAL",
	"TEXT",
	"BLOB",
	"NUMERIC",
	"CHAR",
];

/// Whether `word` is one of [`KEYWORDS`], case-insensitively.
pub fn is_keyword(word: &str) -> bool {
	KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word))
}

/// Which family a built-in function belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
	/// Core scalar functions.
	Core,
	/// Date and time functions.
	DateTime,
	/// Aggregate functions.
	Aggregate,
	/// Window functions.
	Window,
	/// Math functions (SQLite 3.35+, when compiled in).
	Math,
	/// JSON functions.
	Json,
}

/// One overload of a built-in SQL function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
	/// Its name, lowercase (SQL function names are case-insensitive).
	pub name:  &'static str,
	/// Its argument list as shown in completion: `(X,Y)`.
	pub args:  &'static str,
	/// What it does, in one or two sentences.
	pub doc:   &'static str,
	/// Its family.
	pub group: Group,
}

const fn f(name: &'static str, args: &'static str, doc: &'static str, group: Group) -> Function {
	Function { name, args, doc, group }
}

/// Every built-in function overload the editor completes, in DB4S's order
/// (core, date and time, aggregate, window, math) followed by JSON.
pub const FUNCTIONS: &[Function] = &[
	f(
		"abs",
		"(X)",
		"The abs(X) function returns the absolute value of the numeric argument X.",
		Group::Core,
	),
	f(
		"changes",
		"()",
		"The changes() function returns the number of database rows that were changed or inserted \
		 or deleted by the most recently completed INSERT, DELETE, or UPDATE statement.",
		Group::Core,
	),
	f(
		"char",
		"(X1,X2,...)",
		"The char(X1,X2,...,XN) function returns a string composed of characters having the unicode \
		 code point values of integers X1 through XN, respectively.",
		Group::Core,
	),
	f(
		"coalesce",
		"(X,Y,...)",
		"The coalesce() function returns a copy of its first non-NULL argument, or NULL if all \
		 arguments are NULL",
		Group::Core,
	),
	f(
		"concat",
		"(X,...)",
		"The concat(...) function returns a string which is the concatenation of the string \
		 representation of all of its non-NULL arguments. If all arguments are NULL, then concat() \
		 returns an empty string.",
		Group::Core,
	),
	f(
		"concat_ws",
		"(SEP,X,...)",
		"The concat_ws(SEP,...) function returns a string that is the concatenation of all non-null \
		 arguments beyond the first argument, using the text value of the first argument as a \
		 separator.",
		Group::Core,
	),
	f(
		"format",
		"(FORMAT,...)",
		"The format(FORMAT,...) SQL function works like the sqlite3_mprintf() C-language function \
		 and the printf() function from the standard C library.",
		Group::Core,
	),
	f(
		"glob",
		"(X,Y)",
		"The glob(X,Y) function is equivalent to the expression \"Y GLOB X\".",
		Group::Core,
	),
	f(
		"ifnull",
		"(X,Y)",
		"The ifnull() function returns a copy of its first non-NULL argument, or NULL if both \
		 arguments are NULL.",
		Group::Core,
	),
	f(
		"instr",
		"(X,Y)",
		"The instr(X,Y) function finds the first occurrence of string Y within string X and returns \
		 the number of prior characters plus 1, or 0 if Y is nowhere found within X.",
		Group::Core,
	),
	f(
		"hex",
		"(X)",
		"The hex() function interprets its argument as a BLOB and returns a string which is the \
		 upper-case hexadecimal rendering of the content of that blob.",
		Group::Core,
	),
	f(
		"iif",
		"(X,Y,Z)",
		"The iif(X,Y,Z) function returns the value Y if X is true, and Z otherwise.",
		Group::Core,
	),
	f(
		"last_insert_rowid",
		"()",
		"The last_insert_rowid() function returns the ROWID of the last row insert from the \
		 database connection which invoked the function.",
		Group::Core,
	),
	f(
		"length",
		"(X)",
		"For a string value X, the length(X) function returns the number of characters (not bytes) \
		 in X prior to the first NUL character.",
		Group::Core,
	),
	f(
		"like",
		"(X,Y)",
		"The like() function is used to implement the \"Y LIKE X\" expression.",
		Group::Core,
	),
	f(
		"like",
		"(X,Y,Z)",
		"The like() function is used to implement the \"Y LIKE X ESCAPE Z\" expression.",
		Group::Core,
	),
	f(
		"likelihood",
		"(X,Y)",
		"The purpose of the likelihood(X,Y) function is to provide a hint to the query planner that \
		 the argument X is a boolean that is true with a probability of approximately Y.",
		Group::Core,
	),
	f(
		"likely",
		"(X)",
		"The purpose of the likely(X) function is to provide a hint to the query planner that the \
		 argument X is a boolean value that is usually true.",
		Group::Core,
	),
	f(
		"load_extension",
		"(X)",
		"The load_extension(X) function loads SQLite extensions out of the shared library file \
		 named X.\nUse of this function must be authorized from Preferences.",
		Group::Core,
	),
	f(
		"load_extension",
		"(X,Y)",
		"The load_extension(X) function loads SQLite extensions out of the shared library file \
		 named X using the entry point Y.\nUse of this function must be authorized from Preferences.",
		Group::Core,
	),
	f(
		"lower",
		"(X)",
		"The lower(X) function returns a copy of string X with all ASCII characters converted to \
		 lower case.",
		Group::Core,
	),
	f("ltrim", "(X)", "ltrim(X) removes spaces from the left side of X.", Group::Core),
	f(
		"ltrim",
		"(X,Y)",
		"The ltrim(X,Y) function returns a string formed by removing any and all characters that \
		 appear in Y from the left side of X.",
		Group::Core,
	),
	f(
		"max",
		"(X,Y,...)",
		"The multi-argument max() function returns the argument with the maximum value, or return \
		 NULL if any argument is NULL.",
		Group::Core,
	),
	f(
		"min",
		"(X,Y,...)",
		"The multi-argument min() function returns the argument with the minimum value.",
		Group::Core,
	),
	f(
		"nullif",
		"(X,Y)",
		"The nullif(X,Y) function returns its first argument if the arguments are different and \
		 NULL if the arguments are the same.",
		Group::Core,
	),
	f(
		"octet_length",
		"(X)",
		"The octet_length(X) function returns the number of bytes in the encoding of X.",
		Group::Core,
	),
	f(
		"printf",
		"(FORMAT,...)",
		"The printf(FORMAT,...) SQL function works like the sqlite3_mprintf() C-language function \
		 and the printf() function from the standard C library.",
		Group::Core,
	),
	f(
		"quote",
		"(X)",
		"The quote(X) function returns the text of an SQL literal which is the value of its \
		 argument suitable for inclusion into an SQL statement.",
		Group::Core,
	),
	f(
		"random",
		"()",
		"The random() function returns a pseudo-random integer between -9223372036854775808 and \
		 +9223372036854775807.",
		Group::Core,
	),
	f(
		"randomblob",
		"(N)",
		"The randomblob(N) function return an N-byte blob containing pseudo-random bytes.",
		Group::Core,
	),
	f(
		"replace",
		"(X,Y,Z)",
		"The replace(X,Y,Z) function returns a string formed by substituting string Z for every \
		 occurrence of string Y in string X.",
		Group::Core,
	),
	f(
		"round",
		"(X)",
		"The round(X) function returns a floating-point value X rounded to zero digits to the right \
		 of the decimal point.",
		Group::Core,
	),
	f(
		"round",
		"(X,Y)",
		"The round(X,Y) function returns a floating-point value X rounded to Y digits to the right \
		 of the decimal point.",
		Group::Core,
	),
	f("rtrim", "(X)", "rtrim(X) removes spaces from the right side of X.", Group::Core),
	f(
		"rtrim",
		"(X,Y)",
		"The rtrim(X,Y) function returns a string formed by removing any and all characters that \
		 appear in Y from the right side of X.",
		Group::Core,
	),
	f(
		"soundex",
		"(X)",
		"The soundex(X) function returns a string that is the soundex encoding of the string X.",
		Group::Core,
	),
	f(
		"substr",
		"(X,Y)",
		"substr(X,Y) returns all characters through the end of the string X beginning with the Y-th.",
		Group::Core,
	),
	f(
		"substr",
		"(X,Y,Z)",
		"The substr(X,Y,Z) function returns a substring of input string X that begins with the Y-th \
		 character and which is Z characters long.",
		Group::Core,
	),
	f(
		"total_changes",
		"()",
		"The total_changes() function returns the number of row changes caused by INSERT, UPDATE or \
		 DELETE statements since the current database connection was opened.",
		Group::Core,
	),
	f("trim", "(X)", "trim(X) removes spaces from both ends of X.", Group::Core),
	f(
		"trim",
		"(X,Y)",
		"The trim(X,Y) function returns a string formed by removing any and all characters that \
		 appear in Y from both ends of X.",
		Group::Core,
	),
	f(
		"typeof",
		"(X)",
		"The typeof(X) function returns a string that indicates the datatype of the expression X.",
		Group::Core,
	),
	f(
		"unhex",
		"(X)",
		"The unhex(X) function returns a BLOB value which is the decoding of the hexadecimal string \
		 X. X must be a pure hexadecimal string.",
		Group::Core,
	),
	f(
		"unhex",
		"(X,Y)",
		"The unhex(X,Y) function returns a BLOB value which is the decoding of the hexadecimal \
		 string X. If X contains any characters that are not hexadecimal digits and which are not \
		 in Y, then unhex(X,Y) returns NULL.",
		Group::Core,
	),
	f(
		"unicode",
		"(X)",
		"The unicode(X) function returns the numeric unicode code point corresponding to the first \
		 character of the string X.",
		Group::Core,
	),
	f(
		"unlikely",
		"(X)",
		"The purpose of the unlikely(X) function is to provide a hint to the query planner that the \
		 argument X is a boolean value that is usually not true.",
		Group::Core,
	),
	f(
		"upper",
		"(X)",
		"The upper(X) function returns a copy of input string X in which all lower-case ASCII \
		 characters are converted to their upper-case equivalent.",
		Group::Core,
	),
	f(
		"zeroblob",
		"(N)",
		"The zeroblob(N) function returns a BLOB consisting of N bytes of 0x00.",
		Group::Core,
	),
	f(
		"date",
		"(timestring,modifier,modifier,...)",
		"The date() function returns the date as text in this format: YYYY-MM-DD.",
		Group::DateTime,
	),
	f(
		"time",
		"(timestring,modifier,modifier,...)",
		"The time() function returns the time as text in this format: HH:MM:SS.",
		Group::DateTime,
	),
	f(
		"datetime",
		"(timestring,modifier,modifier,...)",
		"The datetime() function returns the date and time as text in this format: YYYY-MM-DD \
		 HH:MM:SS.",
		Group::DateTime,
	),
	f(
		"julianday",
		"(timestring,modifier,modifier,...)",
		"The julianday() function returns the Julian day - the fractional number of days since noon \
		 in Greenwich on November 24, 4714 B.C.",
		Group::DateTime,
	),
	f(
		"strftime",
		"(format,timestring,modifier,modifier,...)",
		"The strftime() function returns the date formatted according to the format string \
		 specified as the first argument.",
		Group::DateTime,
	),
	f(
		"unixepoch",
		"(timestring,modifier,modifier,...)",
		"The unixepoch() function returns a unix timestamp - the number of seconds since 1970-01-01 \
		 00:00:00 UTC.",
		Group::DateTime,
	),
	f(
		"timediff",
		"(time-value-1,time-value-2)",
		"The timediff(A,B) function returns a string that describes the amount of time that must be \
		 added to B in order to reach time A.",
		Group::DateTime,
	),
	f(
		"avg",
		"(X)",
		"The avg() function returns the average value of all non-NULL X within a group.",
		Group::Aggregate,
	),
	f(
		"count",
		"(X)",
		"The count(X) function returns a count of the number of times that X is not NULL in a group.",
		Group::Aggregate,
	),
	f(
		"group_concat",
		"(X)",
		"The group_concat() function returns a string which is the concatenation of all non-NULL \
		 values of X.",
		Group::Aggregate,
	),
	f(
		"group_concat",
		"(X,Y)",
		"The group_concat() function returns a string which is the concatenation of all non-NULL \
		 values of X. If parameter Y is present then it is used as the separator between instances \
		 of X.",
		Group::Aggregate,
	),
	f(
		"string_agg",
		"(X,Y)",
		"string_agg(X,Y) function is an alias for group_concat(X,Y). String_agg() is compatible \
		 with PostgreSQL and SQL-Server and group_concat() is compatible with MySQL.",
		Group::Aggregate,
	),
	f(
		"max",
		"(X)",
		"The max() aggregate function returns the maximum value of all values in the group.",
		Group::Aggregate,
	),
	f(
		"min",
		"(X)",
		"The min() aggregate function returns the minimum non-NULL value of all values in the group.",
		Group::Aggregate,
	),
	f(
		"sum",
		"(X)",
		"The sum() and total() aggregate functions return sum of all non-NULL values in the group.",
		Group::Aggregate,
	),
	f(
		"total",
		"(X)",
		"The sum() and total() aggregate functions return sum of all non-NULL values in the group.",
		Group::Aggregate,
	),
	f(
		"row_number",
		"()",
		"The number of the row within the current partition. Rows are numbered starting from 1 in \
		 the order defined by the ORDER BY clause in the window definition, or in arbitrary order \
		 otherwise.",
		Group::Window,
	),
	f(
		"rank",
		"()",
		"The row_number() of the first peer in each group - the rank of the current row with gaps. \
		 If there is no ORDER BY clause, then all rows are considered peers and this function \
		 always returns 1.",
		Group::Window,
	),
	f(
		"dense_rank",
		"()",
		"The number of the current row's peer group within its partition - the rank of the current \
		 row without gaps. Partitions are numbered starting from 1 in the order defined by the \
		 ORDER BY clause in the window definition. If there is no ORDER BY clause, then all rows \
		 are considered peers and this function always returns 1.",
		Group::Window,
	),
	f(
		"percent_rank",
		"()",
		"Despite the name, this function always returns a value between 0.0 and 1.0 equal to (rank \
		 - 1)/(partition-rows - 1), where rank is the value returned by built-in window function \
		 rank() and partition-rows is the total number of rows in the partition. If the partition \
		 contains only one row, this function returns 0.0.",
		Group::Window,
	),
	f(
		"cume_dist",
		"()",
		"The cumulative distribution. Calculated as row-number/partition-rows, where row-number is \
		 the value returned by row_number() for the last peer in the group and partition-rows the \
		 number of rows in the partition.",
		Group::Window,
	),
	f(
		"ntile",
		"(N)",
		"Argument N is handled as an integer. This function divides the partition into N groups as \
		 evenly as possible and assigns an integer between 1 and N to each group, in the order \
		 defined by the ORDER BY clause, or in arbitrary order otherwise. If necessary, larger \
		 groups occur first. This function returns the integer value assigned to the group that the \
		 current row is a part of.",
		Group::Window,
	),
	f(
		"lag",
		"(expr)",
		"Returns the result of evaluating expression expr against the previous row in the \
		 partition. Or, if there is no previous row (because the current row is the first), NULL.",
		Group::Window,
	),
	f(
		"lag",
		"(expr,offset)",
		"If the offset argument is provided, then it must be a non-negative integer. In this case \
		 the value returned is the result of evaluating expr against the row offset rows before the \
		 current row within the partition. If offset is 0, then expr is evaluated against the \
		 current row. If there is no row offset rows before the current row, NULL is returned.",
		Group::Window,
	),
	f(
		"lag",
		"(expr,offset,default)",
		"If default is also provided, then it is returned instead of NULL if the row identified by \
		 offset does not exist.",
		Group::Window,
	),
	f(
		"lead",
		"(expr)",
		"Returns the result of evaluating expression expr against the next row in the partition. \
		 Or, if there is no next row (because the current row is the last), NULL.",
		Group::Window,
	),
	f(
		"lead",
		"(expr,offset)",
		"If the offset argument is provided, then it must be a non-negative integer. In this case \
		 the value returned is the result of evaluating expr against the row offset rows after the \
		 current row within the partition. If offset is 0, then expr is evaluated against the \
		 current row. If there is no row offset rows after the current row, NULL is returned.",
		Group::Window,
	),
	f(
		"lead",
		"(expr,offset,default)",
		"If default is also provided, then it is returned instead of NULL if the row identified by \
		 offset does not exist.",
		Group::Window,
	),
	f(
		"first_value",
		"(expr)",
		"This built-in window function calculates the window frame for each row in the same way as \
		 an aggregate window function. It returns the value of expr evaluated against the first row \
		 in the window frame for each row.",
		Group::Window,
	),
	f(
		"last_value",
		"(expr)",
		"This built-in window function calculates the window frame for each row in the same way as \
		 an aggregate window function. It returns the value of expr evaluated against the last row \
		 in the window frame for each row.",
		Group::Window,
	),
	f(
		"nth_value",
		"(expr,N)",
		"This built-in window function calculates the window frame for each row in the same way as \
		 an aggregate window function. It returns the value of expr evaluated against the row N of \
		 the window frame. Rows are numbered within the window frame starting from 1 in the order \
		 defined by the ORDER BY clause if one is present, or in arbitrary order otherwise. If \
		 there is no Nth row in the partition, then NULL is returned.",
		Group::Window,
	),
	f("acos", "(X)", "Return the arccosine of X. The result is in radians.", Group::Math),
	f("acosh", "(X)", "Return the hyperbolic arccosine of X.", Group::Math),
	f("asin", "(X)", "Return the arcsine of X. The result is in radians.", Group::Math),
	f("asinh", "(X)", "Return the hyperbolic arcsine of X.", Group::Math),
	f("atan", "(X)", "Return the arctangent of X. The result is in radians.", Group::Math),
	f(
		"atan2",
		"(X,Y)",
		"Return the arctangent of Y/X. The result is in radians. The result is placed into correct \
		 quadrant depending on the signs of X and Y.",
		Group::Math,
	),
	f("atanh", "(X)", "Return the hyperbolic arctangent of X.", Group::Math),
	f(
		"ceil",
		"(X)",
		"Return the first representable integer value greater than or equal to X. For positive \
		 values of X, this routine rounds away from zero. For negative values of X, this routine \
		 rounds toward zero.",
		Group::Math,
	),
	f(
		"ceiling",
		"(X)",
		"Return the first representable integer value greater than or equal to X. For positive \
		 values of X, this routine rounds away from zero. For negative values of X, this routine \
		 rounds toward zero.",
		Group::Math,
	),
	f("cos", "(X)", "Return the cosine of X. X is in radians.", Group::Math),
	f("cosh", "(X)", "Return the hyperbolic cosine of X.", Group::Math),
	f("degrees", "(X)", "Convert value X from radians into degrees.", Group::Math),
	f(
		"exp",
		"(X)",
		"Compute e (Euler's number, approximately 2.71828182845905) raised to the power X.",
		Group::Math,
	),
	f(
		"floor",
		"(X)",
		"Return the first representable integer value less than or equal to X. For positive \
		 numbers, this function rounds toward zero. For negative numbers, this function rounds away \
		 from zero.",
		Group::Math,
	),
	f("ln", "(X)", "Return the natural logarithm of X.", Group::Math),
	f("log", "(B,X)", "Return the base-B logarithm of X.", Group::Math),
	f("log", "(X)", "Return the base-10 logarithm for X.", Group::Math),
	f("log10", "(X)", "Return the base-10 logarithm for X.", Group::Math),
	f("log2", "(X)", "Return the logarithm base-2 for the number X.", Group::Math),
	f("mod", "(X,Y)", "Return the remainder after dividing X by Y.", Group::Math),
	f("pi", "()", "Return an approximation for π.", Group::Math),
	f("pow", "(X,Y)", "Compute X raised to the power Y.", Group::Math),
	f("power", "(X,Y)", "Compute X raised to the power Y.", Group::Math),
	f("radians", "(X)", "Convert X from degrees into radians.", Group::Math),
	f("sin", "(X)", "Return the sine of X. X is in radians.", Group::Math),
	f("sinh", "(X)", "Return the hyperbolic sine of X.", Group::Math),
	f("sqrt", "(X)", "Return the square root of X. NULL is returned if X is negative.", Group::Math),
	f("tan", "(X)", "Return the tangent of X. X is in radians.", Group::Math),
	f("tanh", "(X)", "Return the hyperbolic tangent of X.", Group::Math),
	f(
		"trunc",
		"(X)",
		"Return the representable integer in between X and 0 (inclusive) that is furthest away from \
		 zero. Or, in other words, return the integer part of X, rounding toward zero.",
		Group::Math,
	),
	f(
		"json",
		"(X)",
		"The json(X) function verifies that its argument X is a valid JSON string or JSONB blob and \
		 returns a minified version of that JSON string.",
		Group::Json,
	),
	f(
		"jsonb",
		"(X)",
		"The jsonb(X) function returns the binary JSONB representation of the JSON provided as \
		 argument X.",
		Group::Json,
	),
	f(
		"json_array",
		"(value1,value2,...)",
		"The json_array() function accepts zero or more arguments and returns a well-formed JSON \
		 array that is composed from those arguments.",
		Group::Json,
	),
	f(
		"json_array_length",
		"(json)",
		"The json_array_length(X) function returns the number of elements in the JSON array X, or 0 \
		 if X is some kind of JSON value other than an array.",
		Group::Json,
	),
	f(
		"json_array_length",
		"(json,path)",
		"The json_array_length(X,P) function locates the array at path P within X and returns the \
		 length of that array, or 0 if path P locates an element in X that is not a JSON array, and \
		 NULL if path P does not locate any element of X.",
		Group::Json,
	),
	f(
		"json_error_position",
		"(json)",
		"The json_error_position(X) function returns 0 if the input X is a well-formed JSON or \
		 JSON5 string, else the 1-based position of the first syntax error in X.",
		Group::Json,
	),
	f(
		"json_extract",
		"(json,path,...)",
		"The json_extract(X,P1,P2,...) extracts and returns one or more values from the well-formed \
		 JSON at X.",
		Group::Json,
	),
	f(
		"jsonb_extract",
		"(json,path,...)",
		"The jsonb_extract() function works the same as json_extract(), except in cases where \
		 json_extract() would normally return a text JSON array or object; jsonb_extract() returns \
		 them in JSONB format.",
		Group::Json,
	),
	f(
		"json_insert",
		"(json,path,value,...)",
		"The json_insert() function inserts values into the JSON at the given paths when they do \
		 not exist yet; existing values are not overwritten.",
		Group::Json,
	),
	f(
		"json_object",
		"(label1,value1,...)",
		"The json_object() SQL function accepts zero or more pairs of arguments and returns a \
		 well-formed JSON object that is composed from those arguments.",
		Group::Json,
	),
	f(
		"json_patch",
		"(T,P)",
		"The json_patch(T,P) SQL function runs the RFC-7396 MergePatch algorithm to apply patch P \
		 against input T. The patched copy of T is returned.",
		Group::Json,
	),
	f(
		"json_pretty",
		"(json)",
		"The json_pretty(X) function works like json(X) except that it adds extra whitespace to \
		 make the JSON result easier for humans to read.",
		Group::Json,
	),
	f(
		"json_pretty",
		"(json,indent)",
		"The json_pretty(X,Y) function pretty-prints JSON X, using the string Y for each level of \
		 indentation.",
		Group::Json,
	),
	f(
		"json_remove",
		"(json,path,...)",
		"The json_remove(X,P,...) function takes a single JSON value as its first argument followed \
		 by zero or more path arguments. It returns a copy of X with all the elements identified by \
		 path arguments removed.",
		Group::Json,
	),
	f(
		"json_replace",
		"(json,path,value,...)",
		"The json_replace() function overwrites values that already exist at the given paths in the \
		 JSON; paths that do not exist are left alone.",
		Group::Json,
	),
	f(
		"json_set",
		"(json,path,value,...)",
		"The json_set() function overwrites values at the given paths if they exist and creates \
		 them if they do not.",
		Group::Json,
	),
	f(
		"json_type",
		"(json)",
		"The json_type(X) function returns the \"type\" of the outermost element of X: null, true, \
		 false, integer, real, text, array or object.",
		Group::Json,
	),
	f(
		"json_type",
		"(json,path)",
		"The json_type(X,P) function returns the \"type\" of the element in X that is selected by \
		 path P, or NULL if P selects no element.",
		Group::Json,
	),
	f(
		"json_valid",
		"(json)",
		"The json_valid(X) function returns 1 if the argument X is well-formed canonical RFC-7159 \
		 JSON, or 0 otherwise.",
		Group::Json,
	),
	f(
		"json_valid",
		"(json,flags)",
		"The json_valid(X,Y) function returns 1 if X is well-formed JSON of the kinds selected by \
		 the bitmask Y (1 RFC-8259 JSON, 2 JSON5, 4 probably JSONB, 8 strictly JSONB), or 0 \
		 otherwise.",
		Group::Json,
	),
	f(
		"json_quote",
		"(X)",
		"The json_quote(X) function converts the SQL value X (a number or a string) into its \
		 corresponding JSON representation.",
		Group::Json,
	),
	f(
		"json_group_array",
		"(X)",
		"The json_group_array(X) aggregate function returns a JSON array comprised of all X values \
		 in the aggregation.",
		Group::Json,
	),
	f(
		"json_group_object",
		"(NAME,VALUE)",
		"The json_group_object(NAME,VALUE) aggregate function returns a JSON object comprised of \
		 all NAME/VALUE pairs in the aggregation.",
		Group::Json,
	),
	f(
		"json_each",
		"(json)",
		"The json_each(X) table-valued function walks the JSON value X and returns one row for each \
		 element of the top-level array or object.",
		Group::Json,
	),
	f(
		"json_each",
		"(json,path)",
		"The json_each(X,P) table-valued function walks the element of X selected by path P and \
		 returns one row for each of its children.",
		Group::Json,
	),
	f(
		"json_tree",
		"(json)",
		"The json_tree(X) table-valued function recursively walks the JSON value X and returns one \
		 row for each element, descending into arrays and objects.",
		Group::Json,
	),
	f(
		"json_tree",
		"(json,path)",
		"The json_tree(X,P) table-valued function recursively walks the element of X selected by \
		 path P and returns one row for each element in it.",
		Group::Json,
	),
];

/// The overloads of the function `name`, case-insensitively.
pub fn functions(name: &str) -> impl Iterator<Item = &'static Function> + '_ {
	FUNCTIONS
		.iter()
		.filter(move |f| f.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
	use super::{Group, functions, is_keyword};

	#[test]
	fn overloads_are_found_case_insensitively() {
		let substr: Vec<_> = functions("SUBSTR").map(|f| f.args).collect();
		assert_eq!(substr, ["(X,Y)", "(X,Y,Z)"]);
		let max: Vec<_> = functions("max").map(|f| f.group).collect();
		assert_eq!(max, [Group::Core, Group::Aggregate]);
		assert!(is_keyword("autoincrement"));
		assert!(!is_keyword("abs"));
	}
}
