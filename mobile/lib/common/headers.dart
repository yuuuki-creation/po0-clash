import 'package:dio/dio.dart';

extension HeadersFirstValue on Headers {
  String? firstValue(String name) => this[name]?.firstOrNull;
}
