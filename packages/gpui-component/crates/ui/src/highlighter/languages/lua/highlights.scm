[
 "do"
 "else"
 "elseif"
 "end"
 "for"
 "function"
 "goto"
 "if"
 "in"
 "local"
 "repeat"
 "return"
 "then"
 "until"
 "while"
 (break_statement)
] @keyword

[
 "and"
 "not"
 "or"
] @keyword

[
 "+"
 "-"
 "*"
 "/"
 "%"
 "^"
 "#"
 "=="
 "~="
 "<="
 ">="
 "<"
 ">"
 "="
 "&"
 "~"
 "|"
 "<<"
 ">>"
 "//"
 ".."
] @operator

[
 ";"
 ":"
 ","
 "."
] @punctuation.delimiter

[
 "("
 ")"
 "["
 "]"
 "{"
 "}"
] @punctuation.bracket

(nil) @boolean
[
 (false)
 (true)
] @boolean

(vararg_expression) @constant

((identifier) @constant
 (#match? @constant "^[A-Z][A-Z_0-9]*$"))

(number) @number

(string) @string
(escape_sequence) @string.escape

(comment) @comment
(hash_bang_line) @comment

(field name: (identifier) @property)

(dot_index_expression field: (identifier) @property)

(table_constructor
 [
 "{"
 "}"
 ] @punctuation.bracket)

(parameters (identifier) @variable)

(function_call
 name: [
 (identifier) @function
 (dot_index_expression field: (identifier) @function)
 ])

(function_declaration
 name: [
 (identifier) @function
 (dot_index_expression field: (identifier) @function)
 ])

(method_index_expression method: (identifier) @function)

(function_call
 (identifier) @function
 (#any-of? @function

 "assert" "collectgarbage" "dofile" "error" "getfenv" "getmetatable" "ipairs"
 "load" "loadfile" "loadstring" "module" "next" "pairs" "pcall" "print"
 "rawequal" "rawget" "rawset" "require" "select" "setfenv" "setmetatable"
 "tonumber" "tostring" "type" "unpack" "xpcall"))

(variable_list
 attribute: (attribute
 (identifier) @attribute))

((identifier) @variable.special
 (#eq? @variable.special "self"))

(identifier) @variable
