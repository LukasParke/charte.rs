// Plain guard classes referenced by controllers through @UseGuards. They
// carry no typed fields, so they are not DTO schema candidates; this file
// needs no '@nestjs/common' import because only the guard identifiers are
// read by the adapter.

export class AuthGuard {
  canActivate(): boolean {
    return true;
  }
}

export class LoggingGuard {
  canActivate(context: unknown): boolean {
    void context;
    return true;
  }
}

export class AuditGuard {
  canActivate(context: unknown): boolean {
    void context;
    return true;
  }
}
