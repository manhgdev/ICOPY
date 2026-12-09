#ifndef ICOPY_CORE_H
#define ICOPY_CORE_H

#ifdef __cplusplus
extern "C" {
#endif

char *icopy_call(const char *store_path, const char *command, const char *args_json);
void icopy_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* ICOPY_CORE_H */
