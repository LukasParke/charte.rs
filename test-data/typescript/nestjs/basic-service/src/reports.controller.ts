// This controller deliberately does not import '@nestjs/common' directly:
// it is only discovered through app.module.ts's controllers array, locking
// in the module-based cross-file discovery path.

/**
 * Plain DTO class so the module-discovered file also contributes schemas.
 */
class ReportDto {
  id!: string;
  summary!: string;
}

@ApiTags('reports')
@Controller('reports')
export class ReportsController {
  /** Summarize all reports. */
  @Get('summary')
  summary(): ReportDto {
    return { id: 'r_1', summary: 'all good' };
  }

  @All('*')
  fallback(): void {}
}
