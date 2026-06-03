import {
  Body,
  Controller,
  Delete,
  Get,
  Header,
  Headers,
  HttpCode,
  Param,
  Post,
  Put,
  Query,
  Redirect,
  UploadedFile,
} from '@nestjs/common';

class CreateUserDto {
  name!: string;
  email!: string;
}

class UserDto {
  id!: string;
  name!: string;
}

@Controller('users')
export class UsersController {
  @Get()
  @Header('X-Fixture', 'nestjs')
  listUsers(@Query('limit') limit: string, @Headers('x-trace-id') traceId: string): UserDto[] {
    return [{ id: traceId, name: `limit=${limit}` }];
  }

  @Post()
  @HttpCode(201)
  createUser(@Body() body: CreateUserDto): UserDto {
    return { id: 'u_123', name: body.name };
  }

  @Get(':id')
  getUser(@Param('id') id: string): UserDto {
    return { id, name: 'Ada' };
  }

  @Put(':id/avatar')
  uploadAvatar(@Param('id') id: string, @UploadedFile() file: unknown): UserDto {
    return { id, name: String(file) };
  }

  @Delete(':id')
  @HttpCode(204)
  deleteUser(@Param('id') id: string): void {
    void id;
  }

  @Get(':id/legacy')
  @Redirect('/users', 302)
  legacyUser(@Param('id') id: string): void {
    void id;
  }
}
