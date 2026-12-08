// Generates tests/data/graphql-js.json: what graphql-js 16.15 says of each
// case (tests/graphql_js.rs compares the IDE's validation with it): the
// `validate` errors (its `specifiedRules`, in its order, with where), or
// for a case with variables `getVariableValues`'s (coerceVariableValues).
//
//   NODE_PATH=<dir with graphql@16.15> node graphql-js.mjs > graphql-js.json
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const { buildSchema, parse, validate, version } = require('graphql');
const { getVariableValues } = require('graphql/execution/values');

const schemas = {
 "sdl": "\n\"\"\"The root\"\"\"\ntype Query {\n  user(id: ID!): User\n  \"Everyone\"\n  users(role: Role, filter: UserFilter, first: Int = 10): [User!]!\n  search(text: String!): [SearchResult!]!\n  node(id: ID!): Node\n}\ntype Mutation { createUser(input: NewUser!): User }\ninterface Node { id: ID! }\ntype User implements Node {\n  id: ID!\n  name: String\n  email: String @deprecated(reason: \"no\")\n  role: Role!\n  posts: [Post!]!\n}\ntype Post implements Node { id: ID! title: String }\nunion SearchResult = User | Post\nenum Role { ADMIN EDITOR VIEWER @deprecated }\ninput UserFilter { name: String, role: Role, active: Boolean! = true, tags: [String!] }\ninput NewUser { name: String! role: Role = VIEWER }\ndirective @cached(ttl: Int!) on FIELD | QUERY\n",
 "rules": "\ntype Query {\n  dog(id: ID!): Dog\n  pets(kind: Kind, first: Int = 10, where: Where): [Pet!]!\n  pet(by: PetBy!): Pet\n  search(text: String!, opts: Opts): [Result!]!\n  echo(s: String, n: Int, f: Float, b: Boolean, l: [Int!], m: [[String]], k: Kind, id: ID): String\n}\ntype Mutation { add(input: NewDog!): Dog }\ntype Subscription { barked: Dog, meowed: Cat }\ninterface Pet { id: ID! name: String }\ntype Dog implements Pet {\n  id: ID!\n  name: String\n  nickname: String\n  barks: Boolean\n  owner: Human\n  friends(first: Int): [Pet]\n  size(unit: Unit = CM): Float\n}\ntype Cat implements Pet { id: ID! name: String meows: Boolean owner: Human size: Int }\ntype Human { name: String pets: [Pet] }\nunion Result = Dog | Cat | Human\nenum Kind { DOG CAT }\nenum Unit { CM INCH }\ninput Where { name: String, kind: Kind, tags: [String!], nested: Where, min: Int! = 0 }\ninput PetBy @oneOf { id: ID, name: String }\ninput NewDog { name: String!, kind: Kind = DOG, by: PetBy }\ninput Opts { limit: Int!, deep: Where }\ndirective @tag(name: String!) repeatable on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT | QUERY\ndirective @once on FIELD | QUERY | VARIABLE_DEFINITION | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT\n"
};

const cases = [
  {"schema": "sdl", "query": "{ users { id name } }"},
  {"schema": "sdl", "query": "query Q($r: Role = ADMIN) { users(role: $r) { id } }"},
  {"schema": "sdl", "query": "{ users { nope } }"},
  {"schema": "sdl", "query": "{ users(nope: 1) { id } }"},
  {"schema": "sdl", "query": "{ user { id } }"},
  {"schema": "sdl", "query": "{ users(first: \"ten\", role: BOSS) { id } }"},
  {"schema": "sdl", "query": "{ users(filter: { nope: 1, active: null }) { id } }"},
  {"schema": "sdl", "query": "mutation { createUser(input: {}) { id } }"},
  {"schema": "sdl", "query": "query Q($x: Nope, $y: Int) { users(first: $z) { id } }"},
  {"schema": "sdl", "query": "query Q($id: String) { user(id: $id) { id } }"},
  {"schema": "sdl", "query": "{ users @cached { id } }"},
  {"schema": "sdl", "query": "query @include(if: true) { users @nope { id } }"},
  {"schema": "sdl", "query": "{ users { id { x } role } user(id: 1) }"},
  {"schema": "sdl", "query": "{ users { ...Missing ...P } } fragment P on Post { id } fragment Q on User { id }"},
  {"schema": "sdl", "query": "query Q($id: ID!) { node(id: $id) { ...F } } fragment F on Node { id ... on User { posts { id } } }"},
  {"schema": "sdl", "query": "{ users { id }"},
  {"schema": "sdl", "query": "{ users(first: ) { id } }"},
  {"schema": "sdl", "query": "{ users(first: 99999999999, role: \"ADMIN\") { id } }"},
  {"schema": "sdl", "query": "{ users(filter: { active: 1, tags: [1, \"a\"] }) { id } }"},
  {"schema": "sdl", "query": "{ user(id: true) { id } }"},
  {"schema": "sdl", "query": "query A { users { id } } query A { users { id } }"},
  {"schema": "sdl", "query": "{ users { id } } query B { users { id } }"},
  {"schema": "sdl", "query": "{ search(text: \"a\") { ... on Post { title } ... on Nope { x } ... on Role { y } } }"},
  {"schema": "sdl", "query": "query Q($u: User) { users { id } }"},
  {"schema": "sdl", "query": "query Q($f: Boolean) { users @include(if: $f) { id } }"},
  {"schema": "sdl", "query": "query Q($n: Int) { users(filter: { active: true, tags: $n }) { id } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { name } } type X { a: Int } schema { query: Query } extend type Dog { z: Int }"},
  {"schema": "rules", "query": "subscription S { barked { name } meowed { name } }"},
  {"schema": "rules", "query": "subscription { __typename }"},
  {"schema": "rules", "query": "subscription S { ...F } fragment F on Subscription { barked { id } meowed { id } }"},
  {"schema": "rules", "query": "subscription S { barked { id } } subscription S { meowed { id } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...F } } fragment F on Dog { name } fragment F on Dog { id }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...A } } fragment A on Dog { ...B } fragment B on Dog { ...C } fragment C on Dog { ...A name }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...A } } fragment A on Dog { ...A name }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...A } } fragment A on Dog { friends { ... on Dog { ...B } } } fragment B on Dog { owner { pets { ... on Dog { ...A } } } }"},
  {"schema": "rules", "query": "query Q($a: Int, $a: Int, $b: Int) { echo(n: $a) }"},
  {"schema": "rules", "query": "{ echo(s: \"a\", s: \"b\", s: \"c\") }"},
  {"schema": "rules", "query": "{ echo @tag(name: \"a\", name: \"b\") }"},
  {"schema": "rules", "query": "{ echo @once @once @tag(name: \"a\") @tag(name: \"b\") }"},
  {"schema": "rules", "query": "query @once @once { echo }"},
  {"schema": "rules", "query": "query Q($v: Int @once @once) { echo(n: $v) }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...F @once @once ... @once @once { name } } } fragment F on Dog @once @once { id }"},
  {"schema": "rules", "query": "{ pets(where: { name: \"a\", name: \"b\", nested: { kind: DOG, kind: CAT } }) { id } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { name: nickname name } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { friends(first: 1) { id } friends(first: 2) { id } } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { friends(first: 1) { id } friends(first: 1) { id } size(unit: CM) size(unit: INCH) } }"},
  {"schema": "rules", "query": "{ pets { ... on Dog { size } ... on Cat { size } } }"},
  {"schema": "rules", "query": "{ pets { ... on Dog { name } ... on Cat { name: meows } } }"},
  {"schema": "rules", "query": "{ pets { name ... on Dog { name: nickname } } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { owner { name } owner { name: pets { id } } } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...A ...B } } fragment A on Dog { x: name } fragment B on Dog { x: nickname }"},
  {"schema": "rules", "query": "{ dog(id: 1) { x: name ...A } } fragment A on Dog { x: barks }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...A } } fragment A on Dog { x: name ...B } fragment B on Dog { x: nickname }"},
  {"schema": "rules", "query": "{ pets { ... on Dog { friends { name } } ... on Cat { friends: owner { name } } } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { owner { pets { id } } owner { pets { id: name } } } }"},
  {"schema": "rules", "query": "{ a: dog(id: 1) { id } a: dog(id: 2) { id } a: pets { id } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { x: name x: nickname x: barks } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ... { x: name } ... { x: nickname } } }"},
  {"schema": "rules", "query": "{ search(text: \"a\") { ... on Dog { v: size } ... on Cat { v: size } ... on Human { v: name } } }"},
  {"schema": "rules", "query": "{ pet(by: { id: 1, name: \"a\" }) { id } }"},
  {"schema": "rules", "query": "{ pet(by: { id: null }) { id } }"},
  {"schema": "rules", "query": "{ pet(by: {}) { id } }"},
  {"schema": "rules", "query": "query Q($i: ID) { pet(by: { id: $i }) { id } }"},
  {"schema": "rules", "query": "query Q($i: ID!) { pet(by: { id: $i }) { id } }"},
  {"schema": "rules", "query": "mutation { add(input: { name: \"a\", by: { id: 1, name: \"b\" } }) { id } }"},
  {"schema": "rules", "query": "query Q($a: Kind, $a: Int) @once @once { dog(id: $zz, id: 2) { name nickname: name bogus ...Missing } pets(kind: $a) { ... on Human { name } } } fragment Unused on Dog { name }"},
  {"schema": "rules", "query": "{ echo(l: [1, \"x\", null]) }"},
  {"schema": "rules", "query": "{ echo(l: 3.5) }"},
  {"schema": "rules", "query": "{ echo(m: [[\"a\"], [1]]) }"},
  {"schema": "rules", "query": "{ echo(m: \"a\") }"},
  {"schema": "rules", "query": "{ echo(s: { a: 1 }) }"},
  {"schema": "rules", "query": "{ pets(where: [1]) { id } }"},
  {"schema": "rules", "query": "{ pets(where: \"x\") { id } }"},
  {"schema": "rules", "query": "{ pets(where: { nested: { tags: [1, { a: [1, 2] }] } }) { id } }"},
  {"schema": "rules", "query": "{ echo(k: dog) }"},
  {"schema": "rules", "query": "{ echo(k: \"DOG\", f: \"1.5\", b: 0, id: 1.5, n: 1.0) }"},
  {"schema": "rules", "query": "{ echo(s: \"\"\"block\"\"\", n: -2147483648, f: 1e3) }"},
  {"schema": "rules", "query": "{ echo @tag(nam: \"a\") }"},
  {"schema": "rules", "query": "{ echo @tag }"},
  {"schema": "rules", "query": "{ echo(nope: 1, s: 1) @once(x: 1) }"},
  {"schema": "rules", "query": "query Q($n: Int = 1) { dog(id: $n) { id } }"},
  {"schema": "rules", "query": "query Q($k: Kind, $m: Int) { pets(where: { kind: $k, min: $m }) { id } }"},
  {"schema": "rules", "query": "query Q($l: [Int]) { echo(l: $l) }"},
  {"schema": "rules", "query": "query Q($l: [Int!]!, $m: [[String]!]) { echo(l: $l, m: $m) }"},
  {"schema": "rules", "query": "query Q($s: String = null) { search(text: $s) { __typename } }"},
  {"schema": "rules", "query": "query Q($s: String = \"x\") { search(text: $s) { __typename } }"},
  {"schema": "rules", "query": "query Q($f: Int) { dog(id: 1) { friends(first: $f) { id } size(unit: $u) } }"},
  {"schema": "rules", "query": "query Q($w: Where) { pets(where: $w) { ...F } } fragment F on Pet { ... on Dog { friends(first: $w) { id } } }"},
  {"schema": "rules", "query": "query Q($o: Opts = { limit: \"x\" }) { search(text: \"a\", opts: $o) { __typename } }"},
  {"schema": "rules", "query": "query Q($v: Dog, $k: [Kind!]! = [DOG, \"CAT\"]) { echo(k: $k) }"},
  {"schema": "rules", "query": "fragment F on Kind { x } { dog(id: 1) { ...F } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ... on Kind { x } ... on Cat { meows } } }"},
  {"schema": "rules", "query": "{ dog(id: 1) { ...H } } fragment H on Human { name }"},
  {"schema": "rules", "query": "{ search(text: \"a\") { name ... on Pet { name } __typename } }"},
  {"schema": "rules", "query": "{ __type(name: \"Dog\") { name } __schema { queryType { name } } }"},
  {"schema": "rules", "query": "{ dog { id } dog(id: 1) { id name { x } } }"},
  {"schema": "rules", "query": "query A { echo } mutation A { add(input: { name: \"x\" }) { id } } subscription A { barked { id } }"},
  {"schema": "rules", "query": "{ echo } { echo }"},
  {"schema": "rules", "query": "query { echo } fragment F on Dog { name } query Q { echo }"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": null}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": 1.5, \"n\": 2147483648, \"k\": [\"DOG\", \"dog\", 3, null], \"w\": {\"name\": 1, \"nope\": true, \"nested\": {\"tags\": [1]}}, \"by\": {\"id\": \"1\", \"name\": \"x\"}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": \"1\", \"w\": \"x\"}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": \"1\", \"by\": {\"id\": null}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": \"1\", \"by\": {}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": \"1\", \"w\": {\"min\": null}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": \"1\", \"k\": \"CAT\", \"n\": 1.0}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": 7, \"n\": \"3\", \"k\": \"CAT\", \"w\": {\"nested\": {\"nested\": {\"nested\": {\"tags\": \"a\", \"kind\": [\"DOG\"]}}}}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": [1,2,3,4,5,6,7,8,9,10,11,12], \"w\": {\"nme\": 1}, \"k\": {\"a\": [1, [2, [3, [4]]]], \"b\": {\"c\": {\"d\": {}}}}}"},
  {"schema": "rules", "query": "query Q($id: ID!, $w: Where, $k: [Kind!], $by: PetBy, $n: Int) { echo }", "variables": "{\"id\": true, \"k\": [], \"by\": {\"name\": \"x\", \"id\": 1}, \"w\": {\"kind\": \"cat\", \"tags\": [\"a\", null]}}"},
  {"schema": "rules", "query": "query Q($id: ID! = 1, $n: Int! = 3, $f: Float!, $s: String, $b: Boolean) { echo }", "variables": "{\"f\": \"x\", \"s\": 1, \"b\": \"true\"}"},
  {"schema": "rules", "query": "query Q($d: Dog, $u: Nope, $l: [Int!]!) { echo }", "variables": "{\"d\": {}, \"l\": [1, 2.5, \"3\"]}"},
  {"schema": "rules", "query": "mutation M($i: NewDog!) { add(input: $i) { id } }", "variables": "{\"i\": {\"kind\": \"DOG\", \"by\": {\"id\": \"1\", \"name\": null}}}"},
  {"schema": "rules", "query": "query Q($f: Float, $n: Int) { echo }", "variables": "{\"f\": \"1e400\", \"n\": -2147483649}"},
  {"schema": "rules", "query": "query Q(\n  $a: Int\n  $b: Kind\n) {\n  dog(id: 1) {\n    # a comment\n    name: nickname\n    name\n  }\n  echo(n: $b)\n}"},
  {"schema": "rules", "query": "{ echo(s: \"çãé — ✓\", n: \"x\") }"},
  {"schema": "rules", "query": "{\n  echo(s: \"\"\"\n    a\n  \"\"\", n: \"x\", k: CAT)\n  pets { ...F }\n}\nfragment F on Pet {\n  ... on Cat { owner { name } }\n  ... on Dog { owner: friends { name } }\n}"},
  {"schema": "rules", "query": "query Q($w: Where = { name: \"a\", nested: { min: null, x: 1 } }, $by: PetBy = { id: 1 }) { pets(where: $w) { id } pet(by: $by) { id } }"},
];

const built = Object.fromEntries(Object.entries(schemas).map(([k, sdl]) => [k, buildSchema(sdl)]));
const where = (e) => (e.locations ? [e.locations[0].line, e.locations[0].column] : [0, 0]);
const out = cases.map((c) => {
  const schema = built[c.schema];
  let doc;
  try {
    doc = parse(c.query);
  } catch (e) {
    return { ...c, errors: [[e.message, ...where(e)]] };
  }
  if (c.variables === undefined) {
    return { ...c, errors: validate(schema, doc).map((e) => [e.message, ...where(e)]) };
  }
  const op = doc.definitions.find((d) => d.kind === 'OperationDefinition');
  const r = getVariableValues(schema, op.variableDefinitions || [], JSON.parse(c.variables));
  return { ...c, errors: (r.errors || []).map((e) => e.message) };
});
console.log(JSON.stringify({ version, schemas, cases: out }, null, 1));
