import {
  All,
  ApiTags,
  Body,
  Controller,
  Delete,
  Get,
  Head,
  Header,
  Headers,
  HttpCode,
  Options,
  Param,
  Patch,
  Post,
  Put,
  Query,
  Redirect,
  Res,
  UploadedFile,
  UseGuards,
  Version,
} from '@nestjs/common';

class AddressDto {
  street!: string;
  city!: string;
}

class CreateUserDto {
  name!: string;
  email!: string;
  age?: number;
  tags!: string[];
  address!: AddressDto;
}

class UserDto {
  id!: string;
  name!: string;
  address?: AddressDto;
}

@ApiTags('users', 'portal')
@Version('1')
@Controller('users')
@UseGuards(LoggingGuard)
export class UsersController {
  /**
   * List users, optionally limited by `limit`.
   * Supports trace propagation via `x-trace-id`.
   */
  @Get()
  @Header('X-Fixture', 'nestjs')
  listUsers(
    @Query('limit') limit: string,
    @Headers('x-trace-id') traceId: string,
  ): UserDto[] {
    return [{ id: traceId, name: `limit=${limit}` }];
  }

  @ApiTags('admin')
  @Post()
  @HttpCode(201)
  createUser(@Body() body: CreateUserDto): UserDto {
    return { id: 'u_123', name: body.name };
  }

  @UseGuards(AuthGuard, AuditGuard)
  @Patch(':id')
  renameUser(@Param('id') id: string, @Body('name') name: string): UserDto {
    return { id, name };
  }

  @Version('v2')
  @Get(':id')
  getUser(@Param('id') id: string): UserDto {
    return { id, name: 'Ada' };
  }

  @Put(':id/avatar')
  uploadAvatar(
    @Param('id') id: string,
    @UploadedFile() avatar: unknown,
  ): UserDto {
    return { id, name: String(avatar) };
  }

  @Delete(':id')
  @HttpCode(204)
  deleteUser(@Param('id') id: string): void {
    void id;
  }

  @Options('probe')
  probeOptions(): void {}

  @Head('meta/:id')
  headUser(@Param('id') id: string): void {
    void id;
  }

  @All('search')
  searchEverywhere(@Query('q') q: string): UserDto[] {
    return [];
  }

  @Get(':id/legacy')
  @Redirect('/users', 301)
  legacyUser(@Param('id') id: string): void {
    void id;
  }

  @Get('raw')
  rawResponse(@Res() response: unknown): void {
    void response;
  }

  @Get(`v${1}/dyn`)
  dynamicVersion(): void {}

  @Get('*splat')
  wildcardRoute(): void {}

  @Get('guarded-dynamic')
  @UseGuards(makeGuard())
  dynamicGuard(): void {}
}
