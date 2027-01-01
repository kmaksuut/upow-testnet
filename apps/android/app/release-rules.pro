# Retain JNI names for methods used by each flavor. R8 can discard unused entry points.
-keepnames class local.upow.testnet1.UpowNative
-keepclassmembernames class local.upow.testnet1.UpowNative { native <methods>; }
-keepattributes Signature,InnerClasses,EnclosingMethod,*Annotation*
