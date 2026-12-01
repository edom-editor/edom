// Keychain probe against a temporary keychain file only. User interaction is off, so a
// call that would show a prompt fails instead.
#include <Security/Security.h>
#include <stdio.h>
#include <string.h>
#ifndef WHO
#define WHO "A"
#endif
OSStatus SecTrustedApplicationCopyRequirement(SecTrustedApplicationRef, SecRequirementRef *);
static const char *who = WHO;
static SecKeychainRef kc;
static CFStringRef str(const char *s) { return CFStringCreateWithCString(NULL, s, kCFStringEncodingUTF8); }
static CFMutableDictionaryRef q(const char *service, int search) {
  CFMutableDictionaryRef d = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  CFDictionarySetValue(d, kSecClass, kSecClassGenericPassword);
  CFDictionarySetValue(d, kSecAttrService, str(service));
  CFDictionarySetValue(d, kSecAttrAccount, str("cookies"));
  if (search) { CFArrayRef l = CFArrayCreate(NULL, (const void **)&kc, 1, &kCFTypeArrayCallBacks); CFDictionarySetValue(d, kSecMatchSearchList, l); }
  else CFDictionarySetValue(d, kSecUseKeychain, kc);
  return d;
}
static void pr(const char *what, OSStatus s) { CFStringRef m = SecCopyErrorMessageString(s, NULL); char b[256] = ""; if (m) CFStringGetCString(m, b, 256, kCFStringEncodingUTF8); printf("%s %s: %d %s\n", who, what, (int)s, b); }
static void acl(const char *service) {
  CFMutableDictionaryRef d = q(service, 1);
  CFDictionarySetValue(d, kSecReturnRef, kCFBooleanTrue);
  CFTypeRef item = NULL; OSStatus s = SecItemCopyMatching(d, &item); pr("ref", s); if (s) return;
  SecAccessRef access; s = SecKeychainItemCopyAccess((SecKeychainItemRef)item, &access); pr("copy-access", s); if (s) return;
  CFArrayRef acls = NULL; s = SecAccessCopyACLList(access, &acls); pr("acl-list", s);
  for (CFIndex i = 0; acls && i < CFArrayGetCount(acls); i++) {
    SecACLRef a = (SecACLRef)CFArrayGetValueAtIndex(acls, i);
    CFArrayRef auths = SecACLCopyAuthorizations(a);
    CFArrayRef apps = NULL; CFStringRef desc = NULL; SecKeychainPromptSelector sel = 0;
    SecACLCopyContents(a, &apps, &desc, &sel);
    char b[4096] = ""; for (CFIndex j = 0; j < CFArrayGetCount(auths); j++) { char t[128]; CFStringGetCString(CFArrayGetValueAtIndex(auths, j), t, 128, kCFStringEncodingUTF8); strcat(b, t); strcat(b, " "); }
    char dd[4096] = ""; if (desc) CFStringGetCString(desc, dd, 4096, kCFStringEncodingUTF8);
    printf("  acl %ld: auths [%s] apps %s desc %.300s\n", (long)i, b, apps ? "list" : "ANY", dd);
    for (CFIndex j = 0; apps && j < CFArrayGetCount(apps); j++) {
      CFDataRef data = NULL; SecTrustedApplicationCopyData((SecTrustedApplicationRef)CFArrayGetValueAtIndex(apps, j), &data);
      printf("    app %ld: %.*s\n", (long)j, data ? (int)CFDataGetLength(data) : 0, data ? (const char *)CFDataGetBytePtr(data) : "");
      SecRequirementRef r = NULL; if (SecTrustedApplicationCopyRequirement((SecTrustedApplicationRef)CFArrayGetValueAtIndex(apps, j), &r) == 0 && r) { CFStringRef rs; SecRequirementCopyString(r, 0, &rs); char t[1024]; CFStringGetCString(rs, t, 1024, kCFStringEncodingUTF8); printf("      requirement: %s\n", t); }
    }
  }
}
int main(int argc, char **argv) {
  if (argc < 4) return 2;
  SecKeychainSetUserInteractionAllowed(false);
  OSStatus s = SecKeychainOpen(argv[2], &kc); if (s) { pr("open", s); return 1; }
  const char *op = argv[1], *service = argv[3];
  if (!strcmp(op, "create")) {
    CFMutableDictionaryRef d = q(service, 0);
    CFDictionarySetValue(d, kSecValueData, CFDataCreate(NULL, (const UInt8 *)"secret-of-A", 11));
    CFDictionarySetValue(d, kSecAttrSynchronizable, kCFBooleanFalse);
    if (argc > 4) CFDictionarySetValue(d, kSecAttrAccessible, kSecAttrAccessibleWhenUnlockedThisDeviceOnly);
    pr("create", SecItemAdd(d, NULL));
  } else if (!strcmp(op, "read")) {
    CFMutableDictionaryRef d = q(service, 1);
    CFDictionarySetValue(d, kSecReturnData, kCFBooleanTrue);
    CFTypeRef r = NULL; s = SecItemCopyMatching(d, &r); pr("read", s);
    if (!s) printf("  data %.*s\n", (int)CFDataGetLength(r), CFDataGetBytePtr(r));
  } else if (!strcmp(op, "attrs")) {
    CFMutableDictionaryRef d = q(service, 1);
    CFDictionarySetValue(d, kSecReturnAttributes, kCFBooleanTrue);
    CFTypeRef r = NULL; s = SecItemCopyMatching(d, &r); pr("attrs", s); if (!s) CFShow(r);
  } else if (!strcmp(op, "update")) {
    CFMutableDictionaryRef d = q(service, 1);
    CFMutableDictionaryRef u = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(u, kSecValueData, CFDataCreate(NULL, (const UInt8 *)"overwritten", 11));
    pr("update-data", SecItemUpdate(d, u));
  } else if (!strcmp(op, "updattr")) {
    CFMutableDictionaryRef d = q(service, 1);
    CFMutableDictionaryRef u = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(u, kSecAttrGeneric, CFDataCreate(NULL, (const UInt8 *)"gen 7", 5));
    pr("update-attr", SecItemUpdate(d, u));
  } else if (!strcmp(op, "create-tight") || !strcmp(op, "tighten")) {
    SecTrustedApplicationRef self = NULL; pr("self", SecTrustedApplicationCreateFromPath(NULL, &self));
    CFArrayRef list = CFArrayCreate(NULL, (const void **)&self, 1, &kCFTypeArrayCallBacks);
    SecAccessRef access = NULL;
    if (!strcmp(op, "create-tight")) {
      pr("access-create", SecAccessCreate(str(service), list, &access));
    } else {
      CFMutableDictionaryRef d = q(service, 1);
      CFDictionarySetValue(d, kSecReturnRef, kCFBooleanTrue);
      CFTypeRef item = NULL; pr("ref", SecItemCopyMatching(d, &item));
      pr("copy-access", SecKeychainItemCopyAccess((SecKeychainItemRef)item, &access));
    }
    CFArrayRef enc = SecAccessCopyMatchingACLList(access, kSecACLAuthorizationEncrypt);
    for (CFIndex i = 0; enc && i < CFArrayGetCount(enc); i++) {
      SecACLRef a = (SecACLRef)CFArrayGetValueAtIndex(enc, i);
      CFArrayRef apps = NULL; CFStringRef desc = NULL; SecKeychainPromptSelector sel = 0;
      SecACLCopyContents(a, &apps, &desc, &sel);
      pr("set-encrypt-acl", SecACLSetContents(a, list, desc, sel));
    }
    if (!strcmp(op, "create-tight")) {
      CFMutableDictionaryRef d = q(service, 0);
      CFDictionarySetValue(d, kSecValueData, CFDataCreate(NULL, (const UInt8 *)"secret-of-A", 11));
      CFDictionarySetValue(d, kSecAttrAccess, access);
      pr("create", SecItemAdd(d, NULL));
    } else {
      CFMutableDictionaryRef d = q(service, 1);
      CFDictionarySetValue(d, kSecReturnRef, kCFBooleanTrue);
      CFTypeRef item = NULL; SecItemCopyMatching(d, &item);
      pr("set-access", SecKeychainItemSetAccess((SecKeychainItemRef)item, access));
    }
  } else if (!strcmp(op, "delete")) {
    pr("delete", SecItemDelete(q(service, 1)));
  } else if (!strcmp(op, "acl")) {
    acl(service);
  } else if (!strcmp(op, "dp")) {
    CFMutableDictionaryRef d = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(d, kSecClass, kSecClassGenericPassword);
    CFDictionarySetValue(d, kSecAttrService, str("edom probe nothing here"));
    CFDictionarySetValue(d, kSecUseDataProtectionKeychain, kCFBooleanTrue);
    CFDictionarySetValue(d, kSecReturnData, kCFBooleanTrue);
    CFTypeRef r = NULL; pr("data-protection read of a missing item", SecItemCopyMatching(d, &r));
  }
  return 0;
}
