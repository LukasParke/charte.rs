import { Module } from '@nestjs/common';

import { ReportsController } from './reports.controller';
import { UsersController } from './users.controller';

@Module({
  controllers: [UsersController, ReportsController],
})
export class AppModule {}
