// Shared JSON Schema constants imported by server.ts. Cross-file schema
// constants are resolved through the import/export map and emitted as named
// component schemas exactly like same-file constants.

export const userSchema = {
  type: 'object',
  required: ['name'],
  properties: {
    name: { type: 'string' },
    email: { type: 'string', format: 'email' },
  },
};

// Nested cross-file resolution: the bare `userSchema` identifier inside this
// constant resolves against this file's own scope.
export const teamSchema = {
  type: 'object',
  required: ['name', 'members'],
  properties: {
    name: { type: 'string' },
    members: { type: 'array', items: userSchema },
  },
};
